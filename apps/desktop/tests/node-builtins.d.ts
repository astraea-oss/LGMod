declare module "node:test" {
  export default function test(name: string, fn: () => void | Promise<void>): void;
  export { test };
}

declare module "node:assert/strict" {
  interface Assert {
    (value: unknown, message?: string | Error): asserts value;
    ok(value: unknown, message?: string | Error): asserts value;
    equal<T>(actual: unknown, expected: T, message?: string | Error): asserts actual is T;
    notEqual(actual: unknown, expected: unknown, message?: string | Error): void;
    deepEqual(actual: unknown, expected: unknown, message?: string | Error): void;
    match(value: string, regExp: RegExp, message?: string | Error): void;
    doesNotMatch(value: string, regExp: RegExp, message?: string | Error): void;
    throws(block: () => unknown, error?: RegExp | Error | ((err: unknown) => boolean), message?: string): void;
    doesNotThrow(block: () => unknown, message?: string): void;
    rejects(block: Promise<unknown> | (() => Promise<unknown>), error?: RegExp | Error | ((err: unknown) => boolean), message?: string): Promise<void>;
  }
  const assert: Assert;
  export default assert;
}

declare module "node:fs" {
  export function readFileSync(path: string | URL, encoding: "utf8"): string;
}
