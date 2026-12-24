let questionOpen = false;

/**
 * Asks the user and waits for the answer. Tauri replaces `window.confirm` with
 * an async function, and a promise is always truthy, so an answer that is not
 * awaited counts as a yes. Use this instead of `window.confirm`.
 *
 * While one question is open, another is not asked and counts as a no. State
 * can change before the answer arrives, so callers must read it again.
 */
export async function confirmAction(message: string): Promise<boolean> {
  if (questionOpen) return false;
  questionOpen = true;
  try {
    return (await window.confirm(message)) === true;
  } finally {
    questionOpen = false;
  }
}
