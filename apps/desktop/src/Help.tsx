import type { ReactNode } from "react";

/** An explanation that stays out of the way until someone asks for it. */
export function Help({ about, children }: { about: string; children: ReactNode }) {
  return <details className="mc-help"><summary>{about}</summary><p className="muted">{children}</p></details>;
}
