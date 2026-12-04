import { useNowSecond } from "./second-clock";

/**
 * Wall-clock time for display, refreshed on the shared second clock only while `live` is true.
 * The value stays frozen while `live` is false.
 */
export function useNow(live: boolean): number {
  return useNowSecond(live);
}
