/** Must match the `card-waiting` animation's duration in styles.css. */
const WAITING_PULSE_MS = 2400;

/**
 * Sets the `--waiting-phase` delay that `card-waiting` reads. The dashboard rebuilds its cards and
 * rows often; phasing the pulse off the wall clock keeps it smooth across rebuilds, and keeps a
 * pane card and its Needs you row breathing in step.
 */
export function phaseWaitingPulse(el: HTMLElement): void {
  el.style.setProperty('--waiting-phase', `-${Date.now() % WAITING_PULSE_MS}ms`);
}
