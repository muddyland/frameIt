/**
 * Copies `text`; false if the browser refused.
 *
 * `navigator.clipboard` exists only on https and localhost, and FrameIT is
 * often served over plain http on a home network, so there is a fallback
 * through a selected textarea. `near` is an element next to the copy button:
 * inside an open modal dialog everything outside it is inert and can't be
 * selected, so the textarea has to go there.
 */
export async function copyText(text: string, near: HTMLElement): Promise<boolean> {
  if (navigator.clipboard) {
    try {
      await navigator.clipboard.writeText(text);
      return true;
    } catch {
      // Permission refused; the fallback may still work.
    }
  }
  const area = document.createElement('textarea');
  area.value = text;
  area.readOnly = true;
  area.className = 'visually-hidden';
  near.append(area);
  try {
    area.select();
    return document.execCommand('copy');
  } catch {
    return false;
  } finally {
    area.remove();
  }
}
