import { useEffect, useRef, type FormEvent, type ReactNode } from "react";
import { createPortal } from "react-dom";

/** A form dialog that keeps the focus inside and returns it afterwards. */
export function Modal({ title, titleId, className = "", busy, onDismiss, onSubmit, children }: {
  title: string; titleId: string; className?: string; busy: boolean;
  onDismiss: () => void; onSubmit: () => void; children: ReactNode;
}) {
  const dialog = useRef<HTMLFormElement>(null);
  const dismiss = useRef(onDismiss);
  dismiss.current = onDismiss;
  useEffect(() => {
    const opener = document.activeElement;
    dialog.current?.focus({ preventScroll: true });
    const keyboard = (event: globalThis.KeyboardEvent) => {
      if (event.key === "Escape") { event.preventDefault(); event.stopPropagation(); dismiss.current(); return; }
      if (event.key !== "Tab" || !dialog.current) return;
      const items = Array.from(dialog.current.querySelectorAll<HTMLElement>("input:not(:disabled),select:not(:disabled),button:not(:disabled)"));
      const first = items[0], last = items.at(-1), focused = document.activeElement;
      if (!first || !dialog.current.contains(focused) || focused === (event.shiftKey ? first : last) || (event.shiftKey && focused === dialog.current)) {
        event.preventDefault(); (event.shiftKey ? last : first)?.focus();
      }
    };
    document.addEventListener("keydown", keyboard, true);
    return () => {
      document.removeEventListener("keydown", keyboard, true);
      if (opener instanceof HTMLElement && opener.isConnected) opener.focus({ preventScroll: true });
    };
  }, []);
  const submit = (event: FormEvent) => { event.preventDefault(); if (!busy) onSubmit(); };
  return createPortal(<div className="modal-backdrop">
    <form ref={dialog} tabIndex={-1} className={`dialog ${className}`} role="dialog" aria-modal="true" aria-labelledby={titleId} aria-busy={busy} onSubmit={submit}>
      <h2 id={titleId}>{title}</h2>
      {children}
    </form>
  </div>, document.body);
}
