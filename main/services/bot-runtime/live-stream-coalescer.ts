/**
 * Producer-side coalescer for high-frequency Bot live stream updates
 * (`partial` and `activity`).
 *
 * Updates are buffered for a short window before sequence numbers are
 * allocated so a newer value supersedes an older pending one with zero `seq`
 * gaps. Any lifecycle event (or clearing `partial` / `activity`) flushes
 * pending updates synchronously first to preserve causal ordering.
 */

export const BOT_LIVE_DEFAULT_COALESCE_WINDOW_MS = 40;

type CoalescedKind = "partial" | "activity";

export interface BotLiveEventCoalescerOptions<TPartial, TActivity> {
  /** Coalescing window in milliseconds. Values `<= 0` flush immediately. */
  windowMs?: number;
  onPartial: (value: TPartial) => void;
  onActivity: (value: TActivity) => void;
  setTimer?: (callback: () => void, ms: number) => unknown;
  clearTimer?: (handle: unknown) => void;
}

export class BotLiveEventCoalescer<TPartial, TActivity> {
  private readonly windowMs: number;
  private readonly onPartial: (value: TPartial) => void;
  private readonly onActivity: (value: TActivity) => void;
  private readonly setTimer: (callback: () => void, ms: number) => unknown;
  private readonly clearTimer: (handle: unknown) => void;

  private _hasPendingPartial = false;
  private _pendingPartial: TPartial | undefined;
  private _hasPendingActivity = false;
  private _pendingActivity: TActivity | undefined;
  private readonly order: CoalescedKind[] = [];
  private timer: unknown;

  constructor(options: BotLiveEventCoalescerOptions<TPartial, TActivity>) {
    this.windowMs = options.windowMs ?? BOT_LIVE_DEFAULT_COALESCE_WINDOW_MS;
    this.onPartial = options.onPartial;
    this.onActivity = options.onActivity;
    this.setTimer =
      options.setTimer ??
      ((callback, ms) => {
        const timer = setTimeout(callback, ms);
        timer.unref?.();
        return timer;
      });
    this.clearTimer =
      options.clearTimer ?? ((handle) => clearTimeout(handle as ReturnType<typeof setTimeout>));
  }

  get hasPendingPartial(): boolean {
    return this._hasPendingPartial;
  }

  get pendingPartial(): TPartial | undefined {
    return this._pendingPartial;
  }

  get hasPendingActivity(): boolean {
    return this._hasPendingActivity;
  }

  get pendingActivity(): TActivity | undefined {
    return this._pendingActivity;
  }

  get hasPending(): boolean {
    return this._hasPendingPartial || this._hasPendingActivity;
  }

  stagePartial(value: TPartial, flushNow = false): void {
    if (!this._hasPendingPartial) {
      this._hasPendingPartial = true;
      this.order.push("partial");
    }
    this._pendingPartial = value;
    if (flushNow || this.windowMs <= 0) {
      this.flush();
      return;
    }
    this.armTimer();
  }

  stageActivity(value: TActivity, flushNow = false): void {
    if (!this._hasPendingActivity) {
      this._hasPendingActivity = true;
      this.order.push("activity");
    }
    this._pendingActivity = value;
    if (flushNow || this.windowMs <= 0) {
      this.flush();
      return;
    }
    this.armTimer();
  }

  /** Deliver pending updates synchronously in arrival order and cancel any timer. */
  flush(): void {
    if (this.timer !== undefined) {
      const handle = this.timer;
      this.timer = undefined;
      this.clearTimer(handle);
    }
    if (this.order.length === 0) return;

    const batch = this.order.splice(0, this.order.length);
    const hasPartial = this._hasPendingPartial;
    const partial = this._pendingPartial as TPartial;
    const hasActivity = this._hasPendingActivity;
    const activity = this._pendingActivity as TActivity;

    this._hasPendingPartial = false;
    this._pendingPartial = undefined;
    this._hasPendingActivity = false;
    this._pendingActivity = undefined;

    for (const kind of batch) {
      if (kind === "partial" && hasPartial) {
        this.onPartial(partial);
      } else if (kind === "activity" && hasActivity) {
        this.onActivity(activity);
      }
    }
  }

  /** Cancel any armed timer and discard buffered updates (for shutdown/close). */
  clear(): void {
    if (this.timer !== undefined) {
      const handle = this.timer;
      this.timer = undefined;
      this.clearTimer(handle);
    }
    this.order.length = 0;
    this._hasPendingPartial = false;
    this._pendingPartial = undefined;
    this._hasPendingActivity = false;
    this._pendingActivity = undefined;
  }

  private armTimer(): void {
    if (this.timer !== undefined) return;
    this.timer = this.setTimer(() => {
      this.timer = undefined;
      this.flush();
    }, this.windowMs);
  }
}
