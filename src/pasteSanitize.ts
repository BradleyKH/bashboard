// Text pasted into a terminal arrives as keystrokes, and xterm.js only rewrites newlines and adds
// the bracketed-paste markers. An ESC in the text could end the bracket early (`ESC[201~`) and
// let the control keys after it (^A, ^K, CR) run a command the user never confirmed, so every
// paste drops the controls a terminal would act on.

// C0 controls except tab, LF, and CR; DEL; and the C1 controls, 8-bit CSI (0x9b) among them.
const PASTE_CONTROLS = /[\x00-\x08\x0b\x0c\x0e-\x1f\x7f-\x9f]/g;

/** `text` without ESC and the other control characters, keeping tab, LF, and CR. */
export function sanitizePaste(text: string): string {
  return text.replace(PASTE_CONTROLS, '');
}
