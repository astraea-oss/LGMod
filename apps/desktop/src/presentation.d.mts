type View = { tone: string; title: string; detail: string; next: string };
export function launchBlocker(state: {healthy: boolean; busy: boolean; prepared: boolean; settingsBlocked: boolean; steamConfigured: boolean}): string;
export function sessionView(session: {state: string; launchState: string}): {label: string; tone: string; canDeactivate: boolean; hint: string};
export function reportView(report: {summary: string; game_started: boolean; projection_visible: boolean; cleanup: string; frameworks: {name: string; state: string; evidence: string}[]; failures: {failures: {operation: string; path: string; errno: number}[]; dropped: number}; redmod?: {phase: string; deployment_only?: boolean}}): View;
