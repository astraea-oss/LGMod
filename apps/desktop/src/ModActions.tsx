import {useEffect, useLayoutEffect, useRef, useState, type KeyboardEvent, type ReactNode, type RefObject} from "react";
import {createPortal} from "react-dom";

type Mod = {id: string; name: string; enabled: boolean};
export type ModMenuTarget = {modId: string; x: number; y: number; opener: HTMLElement};

type MenuAction = {label: string; disabled?: boolean; onClick: () => void};
export function ModContextMenu({mod, target, locked, onClose, onInspect, onReviewSource, sourceAction, versionActions = [], onToggle, onDelete, deleteHint}: {
  mod: Mod; target: ModMenuTarget; locked: boolean;
  onClose: () => void; onInspect: () => void; onReviewSource?: () => void; onToggle: () => void; onDelete?: () => void; deleteHint?: string;
  sourceAction?: MenuAction; versionActions?: MenuAction[];
}) {
  const menu = useRef<HTMLDivElement>(null);
  const [position, setPosition] = useState({left: target.x, top: target.y});
  useLayoutEffect(() => {
    const element = menu.current!;
    const rect = element.getBoundingClientRect();
    setPosition({
      left: Math.max(8, Math.min(target.x, window.innerWidth - rect.width - 8)),
      top: Math.max(8, Math.min(target.y, window.innerHeight - rect.height - 8)),
    });
    element.querySelector<HTMLButtonElement>("button:not(:disabled)")?.focus({preventScroll: true});
  }, [target]);
  useEffect(() => {
    const element = menu.current!;
    const dismissOutside = (event: Event) => { if (!element.contains(event.target as Node)) onClose(); };
    document.addEventListener("pointerdown", dismissOutside, true);
    document.addEventListener("contextmenu", dismissOutside, true);
    document.addEventListener("scroll", onClose, true);
    window.addEventListener("resize", onClose);
    window.addEventListener("blur", onClose);
    return () => {
      document.removeEventListener("pointerdown", dismissOutside, true);
      document.removeEventListener("contextmenu", dismissOutside, true);
      document.removeEventListener("scroll", onClose, true);
      window.removeEventListener("resize", onClose);
      window.removeEventListener("blur", onClose);
    };
  }, [onClose, target]);
  const closeAndRestore = () => {
    if (target.opener.isConnected) target.opener.focus({preventScroll: true});
    onClose();
  };
  const keyboard = (event: KeyboardEvent) => {
    if (event.key === "Escape" || event.key === "Tab") {
      event.preventDefault(); event.stopPropagation(); closeAndRestore(); return;
    }
    if (!["ArrowDown", "ArrowUp", "Home", "End"].includes(event.key)) return;
    event.preventDefault(); event.stopPropagation();
    const items = Array.from(menu.current!.querySelectorAll<HTMLButtonElement>("button:not(:disabled)"));
    const current = items.indexOf(document.activeElement as HTMLButtonElement);
    const next = event.key === "Home" ? 0 : event.key === "End" ? items.length - 1
      : (current + (event.key === "ArrowDown" ? 1 : -1) + items.length) % items.length;
    items[next]?.focus({preventScroll: true});
  };
  return createPortal(<div ref={menu} className="menu mod-context-menu" role="menu" aria-label={`Actions for ${mod.name}`} style={position} onKeyDown={keyboard} onContextMenu={event => event.preventDefault()}>
    <button type="button" role="menuitem" onClick={() => { closeAndRestore(); onInspect(); }}>View details</button>
    {onReviewSource&&<button type="button" role="menuitem" onClick={() => { closeAndRestore(); onReviewSource(); }}>Review Nexus source</button>}
    {sourceAction&&<button type="button" role="menuitem" disabled={sourceAction.disabled} onClick={() => { closeAndRestore(); sourceAction.onClick(); }}>{sourceAction.label}</button>}
    <button type="button" role="menuitem" disabled={locked} onClick={() => { closeAndRestore(); onToggle(); }}>{mod.enabled ? "Disable mod" : "Enable mod"}</button>
    {versionActions.map(action => <button type="button" role="menuitem" key={action.label} disabled={action.disabled} onClick={() => { closeAndRestore(); action.onClick(); }}>{action.label}</button>)}
    <div className="menu-separator" role="separator" />
    <button type="button" role="menuitem" className="danger-text" disabled={locked||!onDelete} data-tooltip={deleteHint} onClick={() => { closeAndRestore(); onDelete?.(); }}>Delete mod</button>
  </div>, document.body);
}

/** Dropdown drawn at the document root, so scrolling panes can't clip it. */
export function AnchoredMenu({anchor, onClose, children}: {anchor: RefObject<HTMLElement | null>; onClose: () => void; children: ReactNode}) {
  const menu = useRef<HTMLDivElement>(null);
  const close = useRef(onClose);
  close.current = onClose;
  const [position, setPosition] = useState<{left: number; top: number} | null>(null);
  useLayoutEffect(() => {
    const opener = anchor.current?.getBoundingClientRect();
    const element = menu.current;
    if (!opener || !element) return;
    const {width, height} = element.getBoundingClientRect();
    const below = opener.bottom + 6;
    setPosition({
      left: Math.max(8, Math.min(opener.left, window.innerWidth - width - 8)),
      top: below + height + 8 <= window.innerHeight ? below : Math.max(8, opener.top - 6 - height),
    });
  }, [anchor]);
  useEffect(() => {
    // A fixed menu can't follow its button, so it closes instead.
    const dismiss = (event: Event) => { if (!menu.current?.contains(event.target as Node)) close.current(); };
    const resize = () => close.current();
    document.addEventListener("scroll", dismiss, true);
    window.addEventListener("resize", resize);
    return () => { document.removeEventListener("scroll", dismiss, true); window.removeEventListener("resize", resize); };
  }, []);
  return createPortal(<div ref={menu} className="menu anchored-menu" role="menu" data-menu style={position ?? {left: 0, top: 0, visibility: "hidden"}}>{children}</div>, document.body);
}

export function DeleteModDialog({name, busy, locked, error, onCancel, onConfirm}: {
  name: string; busy: boolean; locked: boolean; error: string;
  onCancel: () => void; onConfirm: () => void;
}) {
  const dialog = useRef<HTMLElement>(null);
  const cancel = useRef<HTMLButtonElement>(null);
  const submitting = useRef(busy);
  submitting.current = busy;
  useEffect(() => {
    const opener = document.activeElement;
    cancel.current?.focus({preventScroll: true});
    const keyboard = (event: globalThis.KeyboardEvent) => {
      if (event.key === "Escape") {
        event.preventDefault(); event.stopPropagation(); if (!submitting.current) onCancel();
      }
      if (event.key !== "Tab") return;
      const items = Array.from(dialog.current!.querySelectorAll<HTMLButtonElement>("button:not(:disabled)"));
      const first = items[0], last = items.at(-1);
      if (!first || !dialog.current!.contains(document.activeElement) || (event.shiftKey ? document.activeElement === first : document.activeElement === last)) {
        event.preventDefault(); (event.shiftKey ? last : first)?.focus();
      }
    };
    document.addEventListener("keydown", keyboard, true);
    return () => {
      document.removeEventListener("keydown", keyboard, true);
      if (opener instanceof HTMLElement && opener.isConnected) opener.focus({preventScroll: true});
    };
  }, [onCancel]);
  return createPortal(<div className="modal-backdrop" onClick={event => { if (event.target === event.currentTarget && !busy) onCancel(); }}>
    <section ref={dialog} className="dialog delete-mod-dialog" role="alertdialog" aria-modal="true" aria-labelledby="delete-mod-title" aria-describedby="delete-mod-description" aria-busy={busy}>
      <h2 id="delete-mod-title">Delete mod?</h2>
      <p id="delete-mod-description">Remove <strong>{name}</strong> from your installed mods? You’ll need to import it again to use it.</p>
      {error && <p className="error-text" role="alert">{error}</p>}
      <footer className="drawer-foot"><span className="spacer" /><button ref={cancel} type="button" className="button ghost" disabled={busy} onClick={onCancel}>Cancel</button><button type="button" className="button danger" disabled={locked} onClick={onConfirm}>{busy ? "Deleting…" : "Delete mod"}</button></footer>
    </section>
  </div>, document.body);
}
