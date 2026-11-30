/** Whether a new view of each kind wraps long lines (docs/design/files.md sections 4.12 to 4.14). */
export interface TextWrap {
  filePreview: boolean;
  gitDiff: boolean;
  searchPreview: boolean;
}
export type TextWrapKey = keyof TextWrap;

export const DEFAULT_TEXT_WRAP: TextWrap = {
  filePreview: false,
  gitDiff: false,
  searchPreview: false,
};

/** workspace.json's `textWrap`; each field that is not `true` reads as off. */
export function parseTextWrap(raw: unknown): TextWrap {
  const r = typeof raw === 'object' && raw !== null ? (raw as Record<string, unknown>) : {};
  const out = { ...DEFAULT_TEXT_WRAP };
  for (const key of Object.keys(out) as TextWrapKey[]) out[key] = r[key] === true;
  return out;
}

let current: TextWrap = { ...DEFAULT_TEXT_WRAP };
let listener: (() => void) | null = null;

export function textWrap(key: TextWrapKey): boolean {
  return current[key];
}

export function textWrapSnapshot(): TextWrap {
  return { ...current };
}

/** Restores the choices from workspace.json, before any pane is built. */
export function loadTextWrap(wrap: TextWrap): void {
  current = { ...wrap };
}

/** A Wrap toggle flipped; the next view of that kind starts at `wrap`. */
export function setTextWrap(key: TextWrapKey, wrap: boolean): void {
  current = { ...current, [key]: wrap };
  listener?.();
}

/** One listener, the workspace saver. */
export function onTextWrapChange(fn: () => void): void {
  listener = fn;
}
