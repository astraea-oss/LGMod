import type { FormEvent, ReactNode } from "react";
import { createPortal } from "react-dom";
import { useModalFocus } from "./useModalFocus.ts";

/** A form dialog that keeps the focus inside and returns it afterwards. */
export function Modal({ title, titleId, className = "", busy, onDismiss, onSubmit, children }: {
  title: string; titleId: string; className?: string; busy: boolean;
  onDismiss: () => void; onSubmit: () => void; children: ReactNode;
}) {
  const dialog = useModalFocus<HTMLFormElement>(onDismiss);
  const submit = (event: FormEvent) => { event.preventDefault(); if (!busy) onSubmit(); };
  return createPortal(<div className="modal-backdrop">
    <form ref={dialog} tabIndex={-1} className={`dialog ${className}`} role="dialog" aria-modal="true" aria-labelledby={titleId} aria-busy={busy} onSubmit={submit}>
      <h2 id={titleId}>{title}</h2>
      {children}
    </form>
  </div>, document.body);
}
