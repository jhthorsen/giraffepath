use crate::helpers::*;

pub async fn get(_session: Session, _url: OriginalUri) -> HttpResult {
    Ok(vec![].into_response())
}
