import { useEffect, useRef, type RefObject } from "react";

const reachable = "a[href],button:not(:disabled),input:not(:disabled),select:not(:disabled),textarea:not(:disabled),summary";

/** Keeps the focus inside a dialog, calls `onDismiss` on Escape, and returns
 * the focus to where it was when the dialog closes. */
export function useModalFocus<T extends HTMLElement>(onDismiss: () => void): RefObject<T | null> {
  const dialog = useRef<T>(null);
  const dismiss = useRef(onDismiss);
  dismiss.current = onDismiss;
  // Read while rendering: an autofocused field has the focus before effects run.
  const opener = useRef(document.activeElement);
  useEffect(() => {
    if (!dialog.current?.contains(document.activeElement)) dialog.current?.focus({ preventScroll: true });
    const keyboard = (event: KeyboardEvent) => {
      if (event.key === "Escape") { event.preventDefault(); event.stopPropagation(); dismiss.current(); return; }
      if (event.key !== "Tab" || !dialog.current) return;
      const items = Array.from(dialog.current.querySelectorAll<HTMLElement>(reachable));
      const first = items[0], last = items.at(-1), focused = document.activeElement;
      if (!first || !dialog.current.contains(focused) || focused === (event.shiftKey ? first : last) || (event.shiftKey && focused === dialog.current)) {
        event.preventDefault(); (event.shiftKey ? last : first)?.focus();
      }
    };
    document.addEventListener("keydown", keyboard, true);
    return () => {
      document.removeEventListener("keydown", keyboard, true);
      if (opener.current instanceof HTMLElement && opener.current.isConnected) opener.current.focus({ preventScroll: true });
    };
  }, []);
  return dialog;
}
