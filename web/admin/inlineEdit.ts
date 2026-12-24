import { nextTick, ref, useId } from 'vue';

/**
 * The open/close state of a list where one row at a time turns into an edit
 * form, and where the keyboard focus goes. Opening replaces the Edit button
 * with the form, so without help the focus falls to `<body>`, where the form
 * never hears Escape.
 *
 * The page puts [`formId`] on the form and [`buttonId`] on each row's Edit
 * button. They are looked up when needed, because both come and go with the
 * form.
 */
export function useInlineEdit() {
  /** The row whose form is open. */
  const editingId = ref<number | null>(null);
  /**
   * Openings are numbered: a save can be answered after its form was cancelled
   * and the same row opened again, so the row's id can't tell the two apart.
   */
  let opening = 0;

  const formId = useId();
  const buttonId = (id: number) => `${formId}-edit-${id}`;

  async function open(id: number) {
    opening += 1;
    editingId.value = id;
    await nextTick();
    focusForm();
  }

  function focusForm() {
    // Not simply the first input: it can be disabled, which takes no focus.
    document.getElementById(formId)?.querySelector<HTMLInputElement>('input:not(:disabled)')?.focus();
  }

  /**
   * To be called when a save has ended. The browser drops the focus to
   * `<body>` when the busy Save button is disabled, and after a failed save
   * the form is still open and has to hear Escape. A focus the user has moved
   * elsewhere meanwhile is theirs.
   */
  async function refocus() {
    await nextTick();
    const at = document.activeElement;
    if (!at || at === document.body) focusForm();
  }

  /** Closes the form and gives the focus back to the row's Edit button. */
  async function close() {
    const id = editingId.value;
    if (id === null) return;
    // A save can land while the user is already typing somewhere else, in the
    // filter say; that focus is theirs. On `<body>` it is only lost: the
    // browser drops it there when the busy Save button is disabled.
    const at = document.activeElement;
    const ours = !at || at === document.body || document.getElementById(formId)?.contains(at);
    editingId.value = null;
    if (!ours) return;
    await nextTick();
    document.getElementById(buttonId(id))?.focus();
  }

  /** To be called when a save starts; the result closes the form open now, and no later one. */
  function closer(): () => void {
    const mine = opening;
    return () => {
      if (mine === opening) void close();
    };
  }

  return { editingId, formId, buttonId, open, close, closer, refocus };
}
