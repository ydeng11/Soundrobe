/**
 * jsdom has no modal `<dialog>`. This gives it the one behaviour the app relies
 * on, that `showModal()` makes the dialog open, so tests can reach its content.
 */
export function installDialogPolyfill(): void {
  const proto = window.HTMLDialogElement.prototype;
  if (typeof proto.showModal === "function") return;
  proto.showModal = function showModal(this: HTMLDialogElement) {
    this.setAttribute("open", "");
  };
  proto.close = function close(this: HTMLDialogElement) {
    this.removeAttribute("open");
  };
}
