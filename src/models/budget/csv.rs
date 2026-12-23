//! Reading transactions from the CSV files that banks export, which differ in encoding,
//! delimiter, columns, date order and what they put above and below the table.

use super::Transaction;
use super::config::{ColumnNames, Config, single_spaced};
use csv::{ReaderBuilder, StringRecord};
use time::{Date, Month};

/// Row problems described for each file, before the rest is only counted.
const MAX_ROW_PROBLEMS: usize = 3;

/// The positions of the columns to read.
struct Columns {
    account: Option<usize>,
    billing: Option<usize>,
    category: Option<usize>,
    date: usize,
    description: usize,
    expense: Option<usize>,
    income: Option<usize>,
}

/// The order of year, month and day in a date.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum DateFormat {
    Ymd,
    Ydm,
    Dmy,
    Mdy,
}

struct Table<'a> {
    headers: StringRecord,
    names: &'a ColumnNames,
    rows: Vec<StringRecord>,
}

impl<'a> Table<'a> {
    /// Finds the header row, which starts the widest table in the file.
    fn find(text: &str, config: &'a Config) -> Option<Self> {
        let mut records = read_records(text);
        let (width, _) = table_size(&records)?;
        let header = records.iter().position(|record| record.len() == width)?;
        let rows = records.split_off(header + 1);
        Some(Self {
            headers: records.pop()?,
            names: &config.columns,
            rows,
        })
    }

    fn columns(&self) -> Result<Columns, String> {
        let is_date = |index| self.has_values(index, |value| parse_date(value, None).is_ok());
        let billing = self.guess(&self.names.billing, is_date);
        let date = self
            .guess(&self.names.date, |index| {
                Some(index) != billing && is_date(index)
            })
            .or_else(|| self.guess_date(billing))
            // The billing date is only the transaction date when there is no other date.
            .or_else(|| self.guess_date(None))
            .ok_or("no date column found")?;
        let billing = billing.filter(|index| *index != date);

        let is_amount = |index| self.has_values(index, |value| parse_amount(value).is_ok());
        let mut income = self.guess(&self.names.income, is_amount);
        let mut expense = self.guess(&self.names.expense, is_amount);
        if income.is_none() && expense.is_none() {
            let amount = self
                .guess(&self.names.amount, is_amount)
                .ok_or("no amount column found")?;
            // Spending is negative in a column for both directions.
            match self.amounts(amount).any(|amount| amount < 0.0) {
                true => income = Some(amount),
                false => expense = Some(amount),
            }
        }

        let taken = [Some(date), billing, income, expense];
        let is_free = |index: usize| !taken.contains(&Some(index));
        let description = self
            .guess(&self.names.description, is_free)
            .or_else(|| self.guess_description(date, is_free))
            .ok_or("no description column found")?;
        let is_free = |index: usize| is_free(index) && index != description;
        Ok(Columns {
            account: self.guess(&self.names.account, |index| {
                let header = self.headers[index].to_lowercase();
                is_free(index) && !header.contains("balance")
            }),
            billing,
            category: self.guess(&self.names.category, is_free),
            date,
            description,
            expense,
            income,
        })
    }

    /// The amounts in a column.
    fn amounts(&self, column: usize) -> impl Iterator<Item = f64> {
        self.rows
            .iter()
            .filter_map(move |row| parse_amount(row.get(column)?).ok())
    }

    /// The first of the date orders that fits the most dates, since each file only has one.
    fn date_format(&self, column: usize) -> Option<DateFormat> {
        let values: Vec<_> = self.rows.iter().filter_map(|row| row.get(column)).collect();
        let fits = |format: &DateFormat| {
            values
                .iter()
                .filter(|value| parse_date(value, Some(*format)).is_ok())
                .count()
        };
        [
            DateFormat::Ymd,
            DateFormat::Ydm,
            DateFormat::Dmy,
            DateFormat::Mdy,
        ]
        .into_iter()
        .rev()
        .max_by_key(fits)
    }

    /// Finds a column by a part of its name. Short names must be whole words.
    fn guess(&self, names: &[String], accept: impl Fn(usize) -> bool) -> Option<usize> {
        names.iter().find_map(|name| {
            self.headers.iter().enumerate().position(|(index, header)| {
                let header = header.trim().to_lowercase();
                let matches = match name.is_ascii() && name.len() <= 3 {
                    true => header
                        .split(|c: char| !c.is_alphanumeric())
                        .any(|word| word == name),
                    false => header.contains(name),
                };
                matches && accept(index)
            })
        })
    }

    fn guess_date(&self, billing: Option<usize>) -> Option<usize> {
        self.rows.iter().find_map(|row| {
            row.iter().enumerate().position(|(index, value)| {
                Some(index) != billing && parse_date(value, None).is_ok()
            })
        })
    }

    /// The column with the longest text in the first row with a date.
    fn guess_description(&self, date: usize, accept: impl Fn(usize) -> bool) -> Option<usize> {
        let row = self
            .rows
            .iter()
            .find(|row| row.get(date).is_some_and(|v| parse_date(v, None).is_ok()))?;
        row.iter()
            .enumerate()
            .take(self.headers.len())
            .filter(|(index, value)| accept(*index) && !value.trim().is_empty())
            .max_by_key(|(_, value)| value.chars().count())
            .map(|(index, _)| index)
    }

    /// Whether the column has values, and enough of them are of the expected kind.
    fn has_values(&self, column: usize, expected: impl Fn(&str) -> bool) -> bool {
        let values = self.rows.iter().filter_map(|row| row.get(column));
        let (mut matching, mut other) = (0, 0);
        for value in values.filter(|value| !value.trim().is_empty()) {
            match expected(value) {
                true => matching += 1,
                false => other += 1,
            }
        }
        matching > other
    }
}

/// Reads the transactions in a CSV file. Also returns descriptions of the rows left out.
pub(super) fn parse(
    text: &str,
    config: &Config,
    default_account: &str,
) -> Result<(Vec<Transaction>, Vec<String>), String> {
    let Some(table) = Table::find(text, config) else {
        return Ok(Default::default());
    };
    if table.rows.is_empty() {
        return Ok(Default::default());
    }
    let columns = table.columns().map_err(|error| {
        let headers: Vec<_> = table.headers.iter().map(single_spaced).collect();
        format!("{error} (columns: {})", headers.join(", "))
    })?;
    let date_format = table.date_format(columns.date);
    let billing_format = columns.billing.and_then(|column| table.date_format(column));
    // Some banks have negative numbers in the column for spending.
    let negative_expenses = columns.income.is_some()
        && columns.expense.is_some_and(|column| {
            table.amounts(column).any(|amount| amount < 0.0)
                && !table.amounts(column).any(|amount| amount > 0.0)
        });
    let expense_sign = if negative_expenses { 1.0 } else { -1.0 };

    let mut account_heading = None;
    let mut transactions = Vec::new();
    let mut problems = Vec::new();
    for row in &table.rows {
        let cell = |column: Option<usize>| {
            let value = single_spaced(row.get(column?)?);
            (!value.is_empty()).then_some(value)
        };
        // Text without any numbers, such as "Total" or "Pending", is not meant to be a date.
        let date_cell = |column| cell(column).filter(|value| value.contains(char::is_numeric));
        let description = cell(Some(columns.description));
        let Some(date) = date_cell(Some(columns.date)) else {
            // Rows without a date are headings, totals and empty lines.
            if let Some(name) = description.as_deref().and_then(account_heading_name) {
                account_heading = Some(name.to_owned());
            }
            continue;
        };
        let has_amount = [columns.income, columns.expense]
            .into_iter()
            .filter_map(cell)
            .any(|value| parse_amount(&value).is_ok());
        let date = match parse_date(&date, date_format) {
            Ok(date) => date,
            // Text below the table, rather than a row in it.
            Err(_) if row.len() != table.headers.len() || !has_amount => continue,
            Err(error) => {
                problems.push((row, error));
                continue;
            }
        };
        let amounts: Result<Vec<_>, _> = [(columns.income, 1.0), (columns.expense, expense_sign)]
            .into_iter()
            .filter_map(|(column, sign)| Some((cell(column)?, sign)))
            .map(|(value, sign)| Ok::<_, String>(parse_amount(&value)? * sign))
            .collect();
        let billed = date_cell(columns.billing)
            .map(|value| parse_date(&value, billing_format))
            .transpose();
        let (amounts, billed, description) = match (amounts, billed, description) {
            (Ok(amounts), _, _) if amounts.is_empty() => {
                problems.push((row, "no amount".into()));
                continue;
            }
            (Ok(amounts), Ok(billed), Some(description)) => (amounts, billed, description),
            (Err(error), _, _) | (_, Err(error), _) => {
                problems.push((row, error));
                continue;
            }
            (_, _, None) => {
                problems.push((row, "no description".into()));
                continue;
            }
        };
        let account = account_heading
            .clone()
            .or_else(|| cell(columns.account))
            .unwrap_or_else(|| default_account.to_owned());
        for amount in amounts.into_iter().filter(|amount| *amount != 0.0) {
            transactions.push(Transaction {
                account: account.clone(),
                amount,
                billed,
                category: cell(columns.category).unwrap_or_default(),
                date,
                description: description.clone(),
                path: String::new(),
            });
        }
    }
    Ok((transactions, describe_problems(&problems)))
}

fn account_heading_name(value: &str) -> Option<&str> {
    let name = value.strip_prefix('【')?.strip_suffix('】')?.trim();
    (!name.is_empty()).then_some(name)
}

/// Rewrites East Asian date notations (such as `２０２６年１月１３日（火）` or
/// `令和8年1月13日`) into a plain `2026-1-13`, and removes the time of day.
fn clean_date(value: &str) -> String {
    let value = half_width(value);
    let value = value.split('(').next().unwrap_or_default().trim();
    let value = match value.split_once([' ', 'T']) {
        Some((date, time)) if time.contains(':') => date,
        _ => value,
    };
    let mut value = value.to_string();
    for (era, offset) in [("令和", 2018), ("平成", 1988), ("昭和", 1925)] {
        let Some((year, rest)) = value
            .strip_prefix(era)
            .and_then(|rest| rest.split_once('年'))
        else {
            continue;
        };
        let year = match year.trim() {
            "元" => Some(1),
            year => year.parse::<i32>().ok(),
        };
        if let Some(year) = year.filter(|year| (1..200).contains(year)) {
            value = format!("{}年{rest}", year + offset);
        }
        break;
    }
    let value: String = value
        .replace(['年', '月', '년', '월'], "-")
        .replace(['日', '일'], "")
        .chars()
        .filter(|character| !character.is_whitespace())
        .collect();
    value.trim_end_matches(['-', '.', '/']).to_string()
}

fn describe_problems(problems: &[(&StringRecord, String)]) -> Vec<String> {
    let mut messages: Vec<_> = problems
        .iter()
        .take(MAX_ROW_PROBLEMS)
        .map(|(row, error)| {
            let line = row.position().map_or(0, csv::Position::line);
            format!("line {line} left out: {error}")
        })
        .collect();
    if problems.len() > MAX_ROW_PROBLEMS {
        messages.push(format!(
            "{} more lines left out",
            problems.len() - MAX_ROW_PROBLEMS
        ));
    }
    messages
}

/// Replaces full-width characters, such as `１` and `，`.
fn half_width(value: &str) -> String {
    value
        .chars()
        .map(|character| match character {
            '\u{FF01}'..='\u{FF5E}' => {
                char::from_u32(character as u32 - 0xFEE0).unwrap_or(character)
            }
            '\u{3000}' => ' ',
            _ => character,
        })
        .collect()
}

/// Whether the digits are grouped as thousands, such as `1,234` or `12.345.678`.
fn is_grouped(number: &str, separator: char) -> bool {
    let mut groups = number.split(separator);
    let first = groups.next().unwrap_or_default();
    (1..=3).contains(&first.len()) && first != "0" && groups.all(|group| group.len() == 3)
}

fn parse_amount(value: &str) -> Result<f64, String> {
    let invalid = || format!("invalid amount \"{}\"", single_spaced(value));
    let number: String = half_width(value)
        .replace("kr", "")
        .chars()
        .filter(|c| !c.is_whitespace() && !matches!(c, '$' | '€' | '£' | '¥' | '￥' | '円' | '\''))
        .map(|c| if c == '−' { '-' } else { c })
        .collect();
    let (sign, digits) = match number.strip_prefix('-') {
        Some(digits) => (-1.0, digits),
        None => (1.0, number.strip_prefix('+').unwrap_or(&number)),
    };
    if !digits.starts_with(|c: char| c.is_ascii_digit() || matches!(c, '.' | ','))
        || digits.contains(|c: char| !c.is_ascii_digit() && !matches!(c, '.' | ','))
    {
        return Err(invalid());
    }
    // With both separators, the last one is for decimals.
    let decimal = match (digits.rfind(','), digits.rfind('.')) {
        (Some(comma), Some(dot)) => Some(if comma > dot { ',' } else { '.' }),
        (Some(_), None) => (!is_grouped(digits, ',')).then_some(','),
        (None, Some(_)) if digits.matches('.').count() == 1 => Some('.'),
        (None, Some(_)) if is_grouped(digits, '.') => None,
        (None, Some(_)) => return Err(invalid()),
        (None, None) => None,
    };
    let plain: String = digits
        .chars()
        .filter(|c| c.is_ascii_digit() || Some(*c) == decimal)
        .map(|c| if Some(c) == decimal { '.' } else { c })
        .collect();
    let amount = plain.parse::<f64>().map_err(|_| invalid())?;
    // Larger numbers are not amounts, and would lose decimals.
    match amount < 1e13 {
        true => Ok(amount * sign),
        false => Err(invalid()),
    }
}

fn parse_date(value: &str, format: Option<DateFormat>) -> Result<Date, String> {
    let invalid = || format!("invalid date \"{}\"", single_spaced(value));
    let cleaned = clean_date(value);
    let parts: Vec<_> = cleaned.split(['.', '/', '-']).collect();
    let [a, b, c] = parts[..] else {
        return Err(invalid());
    };
    let number = |part: &str| part.parse::<u16>().map_err(|_| invalid());
    let numbers = (number(a)?, number(b)?, number(c)?);
    let guessed = match (a.len(), c.len()) {
        // The middle number is the month, unless it is too large.
        (4, _) if numbers.1 > 12 => DateFormat::Ydm,
        (4, _) => DateFormat::Ymd,
        (_, 4) if numbers.1 > 12 => DateFormat::Mdy,
        (_, 4) => DateFormat::Dmy,
        _ => return Err(invalid()),
    };
    let (year, month, day) = match format.unwrap_or(guessed) {
        DateFormat::Ymd => (numbers.0, numbers.1, numbers.2),
        DateFormat::Ydm => (numbers.0, numbers.2, numbers.1),
        DateFormat::Dmy => (numbers.2, numbers.1, numbers.0),
        DateFormat::Mdy => (numbers.2, numbers.0, numbers.1),
    };
    let date = || {
        let month = Month::try_from(u8::try_from(month).ok()?).ok()?;
        Date::from_calendar_date(year.into(), month, u8::try_from(day).ok()?).ok()
    };
    date()
        .filter(|_| (1900..=2100).contains(&year))
        .ok_or_else(invalid)
}

/// Splits the text with the delimiter that gives the largest table.
fn read_records(text: &str) -> Vec<StringRecord> {
    b",;\t|"
        .iter()
        .map(|&delimiter| {
            ReaderBuilder::new()
                .delimiter(delimiter)
                .has_headers(false)
                .flexible(true)
                .from_reader(text.as_bytes())
                .records()
                .filter_map(Result::ok)
                .collect::<Vec<_>>()
        })
        // The first one is returned if several are equal.
        .rev()
        .max_by_key(|records| {
            table_size(records).map_or(0, |(width, rows)| width.saturating_sub(1) * rows)
        })
        .unwrap_or_default()
}

/// The width and number of rows of the widest table. A single wide row is not a table, unless
/// there is nothing else.
fn table_size(records: &[StringRecord]) -> Option<(usize, usize)> {
    let mut widths: Vec<_> = records.iter().map(StringRecord::len).collect();
    widths.sort_unstable();
    let tables: Vec<_> = widths
        .chunk_by(|a, b| a == b)
        .map(|chunk| (chunk[0], chunk.len()))
        .collect();
    let widest = tables.iter().rev().find(|(_, rows)| *rows > 1);
    widest.or(tables.last()).copied()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn columns_are_found_by_the_names_in_the_budget_file() {
        let config = Config::parse("[columns]\ndate = Kjøpt\nexpense = Kostet\n").unwrap();
        let text = "Bokført,Kjøpt,Tekst,Ut,Kostet\n02.02.2026,01.02.2026,Coffee,1,10\n";
        let (transactions, _) = parse(text, &config, "Card").unwrap();
        assert_eq!(transactions[0].date.to_string(), "2026-02-01");
        assert_eq!(transactions[0].amount, -10.0);
    }

    #[test]
    fn date_order_is_the_same_for_the_whole_file() {
        let read = |rows: &str| -> Vec<String> {
            parse_text(&format!("Date,Description,Out\n{rows}"))
                .0
                .iter()
                .map(|transaction| transaction.date.to_string())
                .collect()
        };
        assert_eq!(
            read("01/02/2026,A,1\n01/31/2026,B,1\n"),
            ["2026-01-02", "2026-01-31"]
        );
        assert_eq!(read("01/02/2026,A,1\n"), ["2026-02-01"]);
        assert_eq!(read("2026-01-02 13:45,A,1\n"), ["2026-01-02"]);
        assert_eq!(read("2026-01-02T13:45:00Z,A,1\n"), ["2026-01-02"]);
    }

    #[test]
    fn finds_the_table_between_other_text() {
        let (transactions, problems) = parse_text(
            "Card statement\nCard,Number\nGold,1234\nDate,Description,Amount\n2024/11/1,Coffee,500\n2024/11/2,\"Tea, green\",300\nFooter\n",
        );
        assert_eq!(problems, [""; 0]);
        let rows: Vec<_> = transactions
            .iter()
            .map(|t| (t.description.as_str(), t.amount))
            .collect();
        assert_eq!(rows, [("Coffee", -500.0), ("Tea, green", -300.0)]);
    }

    #[test]
    fn guesses_columns_and_signs() {
        for (text, expected) in [
            // One column for both directions.
            (
                "Date,Description,Amount\n2026-01-01,A,-10\n2026-01-01,B,20\n",
                [-10.0, 20.0],
            ),
            (
                "Date,Description,Amount\n2026-01-01,A,10\n2026-01-01,B,20\n",
                [-10.0, -20.0],
            ),
            // Norwegian, with decimal commas.
            (
                "Dato;Forklaring;Ut fra konto;Inn på konto\n01.01.2026;A;10,50;\n02.01.2026;B;;1.000,25\n",
                [-10.5, 1000.25],
            ),
            // Negative numbers in the column for spending.
            (
                "Dato;Tekst;Ut;Inn\n01.01.2026;A;-10,5;\n02.01.2026;B;;20\n",
                [-10.5, 20.0],
            ),
            // A refund is not spending.
            (
                "Date,Description,In,Out\n2026-01-01,A,,10\n2026-01-01,A,,-10\n",
                [-10.0, 10.0],
            ),
            // The unused direction is zero.
            (
                "Date,Description,Credit,Debit\n2026-01-01,A,0.00,10\n2026-01-01,B,20,0.00\n",
                [-10.0, 20.0],
            ),
            // The names of the columns are not enough.
            (
                "Date,Credit card,Status,Text,Out\n2026-01-01,VISA,ok,A,10\n2026-01-01,VISA,ok,B,20\n",
                [-10.0, -20.0],
            ),
        ] {
            let (transactions, problems) = parse_text(text);
            assert_eq!(problems, [""; 0], "{text}");
            let amounts: Vec<_> = transactions.iter().map(|t| t.amount).collect();
            assert_eq!(amounts, expected, "{text}");
        }
    }

    #[test]
    fn guesses_the_description_from_the_values() {
        let (transactions, _) =
            parse_text("A,B,Out\n2025/08/01,A longer transaction description,500\n");
        assert_eq!(
            transactions[0].description,
            "A longer transaction description"
        );
    }

    #[test]
    fn missing_columns_are_named_in_the_error() {
        for (text, error) in [
            ("A,B\n1,2\n", "no date column found (columns: A, B)"),
            (
                "Date,B\n2026-01-01,x\n",
                "no amount column found (columns: Date, B)",
            ),
        ] {
            assert_eq!(
                parse(text, &Config::parse("").unwrap(), "").unwrap_err(),
                error
            );
        }
        assert_eq!(parse_text(""), Default::default());
        assert_eq!(parse_text("Date,Description,Out\n"), Default::default());
    }

    #[test]
    fn parses_amounts() {
        for (value, expected) in [
            ("$1,234.50", 1234.5),
            ("1.234,56", 1234.56),
            ("1 234,56", 1234.56),
            ("1\u{a0}234,56 kr", 1234.56),
            ("12,50", 12.5),
            ("12,5", 12.5),
            ("0,125", 0.125),
            ("1,234", 1234.0),
            ("1,234,567", 1234567.0),
            ("1.234.567", 1234567.0),
            ("12.5", 12.5),
            ("−12", -12.0),
            ("+12", 12.0),
            ("１，２３４円", 1234.0),
            ("¥-500", -500.0),
        ] {
            assert_eq!(parse_amount(value), Ok(expected), "{value}");
        }
        for value in [
            "",
            "-",
            "NaN",
            "inf",
            "1e5",
            "12-5",
            "1.2.3",
            "a",
            ",",
            "99999999999999",
        ] {
            assert!(parse_amount(value).is_err(), "{value}");
        }
    }

    #[test]
    fn parses_dates() {
        for value in [
            "2026/1/13",
            "13.01.2026",
            "2026-13-01",
            "01.13.2026",
            "2026年1月13日",
            "2026 年 1 月 13 日",
            "２０２６年１月１３日",
            "2026年1月13日（火）",
            "2026/01/13 (Tue)",
            "令和8年1月13日",
            "令和８年１月１３日（火）",
            "2026년 1월 13일",
        ] {
            let date = parse_date(value, None).map(|date| date.to_string());
            assert_eq!(date.as_deref(), Ok("2026-01-13"), "{value}");
        }
        let date = |value, format| parse_date(value, format).map(|date| date.to_string());
        assert_eq!(date("令和元年5月1日", None).unwrap(), "2019-05-01");
        assert_eq!(date("平成31年4月30日", None).unwrap(), "2019-04-30");
        assert_eq!(
            date("01.02.2026", Some(DateFormat::Mdy)).unwrap(),
            "2026-01-02"
        );
        for value in [
            "",
            "not-a-date",
            "令和年1月13日",
            "2026年13月40日",
            "1.2.26",
            "1234.56",
        ] {
            assert!(parse_date(value, None).is_err(), "{value}");
        }
    }

    fn parse_text(text: &str) -> (Vec<Transaction>, Vec<String>) {
        parse(text, &Config::parse("").unwrap(), "Card").unwrap()
    }

    #[test]
    fn reads_japanese_card_statements() {
        let config = Config::parse("").unwrap();
        let (transactions, problems) = parse(
            "\"見本　太郎　様\"\n\"カード種類\",\"カード名称\"\n\"お支払日\",\"今回ご請求額\"\n\
             \"利用日\",\"利用者\",\"利用内容\",\"新規利用額\",\"今回請求額\",\"備考\"\n\
             \"\",\"\",\"【見本　花子　様】\",\"\",\"\",\"\"\n\
             \"2026/1/5\",\"本人\",\"電気　料金\",\"3,000\",\"1,000\",\"\"\n",
            &config,
            "Card",
        )
        .unwrap();
        assert_eq!(problems, [""; 0]);
        assert_eq!(transactions.len(), 1);
        assert_eq!(transactions[0].account, "見本 花子 様");
        assert_eq!(transactions[0].description, "電気 料金");
        assert_eq!(transactions[0].amount, -3000.0);
    }

    #[test]
    fn rows_with_problems_are_described() {
        let (transactions, problems) = parse_text(
            "Date,Description,Out\n2026-01-01,Coffee,10\n,,\n \u{3000}, ,\n Date,Description ,Out\n2026-13-40,Tea,20\n,Total,30\n2026-01-02,Milk,x\n2026-01-03,,5\n2026-01-04,Bread,\n2026-01-05,Rice,y\n",
        );
        assert_eq!(transactions.len(), 1);
        assert_eq!(
            problems,
            [
                "line 6 left out: invalid date \"2026-13-40\"",
                "line 8 left out: invalid amount \"x\"",
                "line 9 left out: no description",
                "2 more lines left out",
            ]
        );
    }

    #[test]
    fn text_below_the_table_is_not_an_invalid_date() {
        let (transactions, problems) = parse_text(
            "Date,Billing date,Description,Out\n2026-01-01,2026-02-10,Coffee,10\n2026-01-01,2026-02-10,Cake,10\nTotal,,Sum,10\n2026-01-02,Pending,Tea,5\nCall 03-1234-5678,,,\n",
        );
        assert_eq!(problems, [""; 0]);
        let billed: Vec<_> = transactions.iter().map(|t| t.billed.is_some()).collect();
        assert_eq!(billed, [true, true, false]);
    }

    #[test]
    fn transaction_date_is_preferred_over_the_billing_date() {
        for (text, date, billed) in [
            (
                "お支払日,ご利用店名,ご利用日,ご利用金額（円）\n2026年7月10日,Cafe,2026年5月6日,500\n",
                "2026-05-06",
                Some("2026-07-10"),
            ),
            (
                "Payment date,Description,Out\n2026-07-10,Cafe,10\n",
                "2026-07-10",
                None,
            ),
        ] {
            let (transactions, _) = parse_text(text);
            assert_eq!(transactions[0].date.to_string(), date);
            let actual = transactions[0].billed.map(|date| date.to_string());
            assert_eq!(actual.as_deref(), billed);
        }
    }
}
