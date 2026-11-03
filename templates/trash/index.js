/**
 * @param {SubmitEvent} evt
 * @returns {void}
 */
function onTrashSubmit(evt) {
  const submitter = /** @type {HTMLButtonElement | null} */ (evt.submitter)
  const message = submitter?.dataset.confirm
  if (message && !confirm(message)) return evt.preventDefault()
  if (submitter?.hasAttribute('data-select-all')) setTrashSelection(true)
}

/** @returns {void} */
function renderTrashForms() {
  /** @type {HTMLInputElement[]} */
  const boxes = [...document.querySelectorAll(`tbody input[name='id[]']`)]
  const selected = boxes.filter((i) => i.checked).length

  $('.trash-action-restore, .trash-action-delete', (i) => {
    i.disabled = selected === 0
    i.dataset.tooltip = i.ariaLabel = i.ariaLabel.replace(/\d+/, selected)
  })

  const $count = $('#trash_files_action .count')
  $count.textContent = $count.textContent.replace(/\d+/, selected)

  /** @type {HTMLInputElement} */
  const $all = $('#trash_select_all')
  $all.checked = boxes.length > 0 && selected === boxes.length
  $all.indeterminate = selected > 0 && selected < boxes.length
}

/**
 * @param {boolean} checked
 * @returns {void}
 */
function setTrashSelection(checked) {
  $(`tbody input[type=checkbox][name='id[]']`, (i) => i.checked = checked)
  renderTrashForms()
}
