/** Design mode is on by default; `AIDEN_DESIGN_MODE=0` turns it off. */
export const DESIGN_MODE_KILL_SWITCH = "AIDEN_DESIGN_MODE";

type Environment = Readonly<Record<string, string | undefined>>;

/** Create Images is always on. */
export function createImagesEnabled(_environment?: Environment): boolean {
  return true;
}

function flagOff(environment: Environment, name: string): boolean {
  const value = environment[name]?.trim().toLowerCase();
  return value === "0" || value === "false" || value === "off" || value === "no";
}

/** Design mode (chat beside a design canvas) is on unless the kill switch turns it off. */
export function designModeEnabled(environment: Environment = process.env): boolean {
  return !flagOff(environment, DESIGN_MODE_KILL_SWITCH);
}

/** The shared studio asset store and `aiden-asset:` protocol are always on with Create Images. */
export function studioAssetsEnabled(_environment?: Environment): boolean {
  return true;
}

export function studioCapabilities(environment: Environment = process.env): {
  createImages: boolean;
  designMode: boolean;
} {
  return {
    createImages: true,
    designMode: designModeEnabled(environment),
  };
}
