import type {ReactNode} from "react";

export function Icon({ children, size = 16 }: { children: ReactNode; size?: number }) {
  return <svg className="icon" width={size} height={size} viewBox="0 0 24 24" aria-hidden="true">{children}</svg>;
}
export const LibraryIcon = () => <Icon size={19}><rect x="4" y="4" width="6.5" height="6.5" rx="1.6" /><rect x="13.5" y="4" width="6.5" height="6.5" rx="1.6" /><rect x="4" y="13.5" width="6.5" height="6.5" rx="1.6" /><rect x="13.5" y="13.5" width="6.5" height="6.5" rx="1.6" /></Icon>;
export const DownloadIcon = () => <Icon size={19}><path d="M12 4v11m0 0-4.5-4.5M12 15l4.5-4.5M5 20h14" /></Icon>;
export const SettingsIcon = () => <Icon size={19}><circle cx="12" cy="12" r="3" /><path d="M19.4 15a1.7 1.7 0 0 0 .3 1.8l.1.1a2 2 0 1 1-2.8 2.8l-.1-.1a1.7 1.7 0 0 0-1.8-.3 1.7 1.7 0 0 0-1 1.5V21a2 2 0 1 1-4 0v-.1a1.7 1.7 0 0 0-1.1-1.5 1.7 1.7 0 0 0-1.8.3l-.1.1a2 2 0 1 1-2.8-2.8l.1-.1a1.7 1.7 0 0 0 .3-1.8 1.7 1.7 0 0 0-1.5-1H3a2 2 0 1 1 0-4h.1a1.7 1.7 0 0 0 1.5-1.1 1.7 1.7 0 0 0-.3-1.8l-.1-.1a2 2 0 1 1 2.8-2.8l.1.1a1.7 1.7 0 0 0 1.8.3H9a1.7 1.7 0 0 0 1-1.5V3a2 2 0 1 1 4 0v.1a1.7 1.7 0 0 0 1 1.5 1.7 1.7 0 0 0 1.8-.3l.1-.1a2 2 0 1 1 2.8 2.8l-.1.1a1.7 1.7 0 0 0-.3 1.8V9a1.7 1.7 0 0 0 1.5 1H21a2 2 0 1 1 0 4h-.1a1.7 1.7 0 0 0-1.5 1Z" /></Icon>;
export const RefreshIcon = () => <Icon><path d="M19.5 11.5a7.5 7.5 0 1 0-2.2 5.3" /><path d="M19.5 4.5v7h-7" /></Icon>;
export const SearchIcon = () => <Icon size={14}><circle cx="11" cy="11" r="6.5" /><path d="m20 20-4.2-4.2" /></Icon>;
export const PlayIcon = () => <Icon size={14}><path className="filled" d="M8 5.5v13l10.5-6.5L8 5.5Z" /></Icon>;
export const PlusIcon = () => <Icon size={14}><path d="M12 5v14M5 12h14" /></Icon>;
export const CaretIcon = () => <Icon size={14}><path d="m6.5 9.5 5.5 5.5 5.5-5.5" /></Icon>;
export const MoreIcon = () => <Icon><circle className="filled" cx="5.5" cy="12" r="1.2" /><circle className="filled" cx="12" cy="12" r="1.2" /><circle className="filled" cx="18.5" cy="12" r="1.2" /></Icon>;
export const CheckIcon = () => <Icon size={14}><path d="m5 12.5 4.5 4.5L19 7.5" /></Icon>;
export const WarnIcon = () => <Icon size={14}><path d="M12 4 2.8 19.5h18.4L12 4Z" /><path d="M12 10v4.5M12 17.2v.1" /></Icon>;
export const ShieldIcon = () => <Icon size={14}><path d="M12 3.5 5 6v5.5c0 4.5 3 7.7 7 9 4-1.3 7-4.5 7-9V6l-7-2.5Z" /><path d="m9 12 2.2 2.2L15.5 10" /></Icon>;
export const CloseIcon = () => <Icon><path d="M6.5 6.5l11 11M17.5 6.5l-11 11" /></Icon>;
export const CopyIcon = () => <Icon size={14}><rect x="9" y="9" width="11" height="11" rx="2" /><path d="M15 9V6a2 2 0 0 0-2-2H6a2 2 0 0 0-2 2v7a2 2 0 0 0 2 2h3" /></Icon>;
