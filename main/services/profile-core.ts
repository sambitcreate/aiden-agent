export const MAX_PROFILE_NAME_LENGTH = 80;

export function normalizeProfileName(value: string): string {
  const withoutControls = value.normalize("NFKC").replace(/\p{Cc}+/gu, " ");
  return withoutControls.replace(/\s+/gu, " ").trim();
}

export function validateProfileName(value: string): string {
  const normalized = normalizeProfileName(value);
  if (!normalized) throw new Error("Enter the name you want shown on your profile.");
  if ([...normalized].length > MAX_PROFILE_NAME_LENGTH) {
    throw new Error(`Profile names can be up to ${MAX_PROFILE_NAME_LENGTH} characters.`);
  }
  return normalized;
}

export interface ProfileServiceDependencies {
  getSettings(): Promise<{ profileName?: string }>;
  setSettings(patch: { profileName: string }, isCurrent?: () => boolean): Promise<unknown>;
  systemDisplayName(): Promise<string>;
}

/** Shared profile behavior; reading an unset profile may seed the host's default name. */
export function createProfileService(deps: ProfileServiceDependencies) {
  return {
    async get(isCurrent: () => boolean = () => true): Promise<{ name: string }> {
      const settings = await deps.getSettings();
      const existing = normalizeProfileName(settings.profileName ?? "");
      if (existing) return { name: existing };
      const name = validateProfileName(await deps.systemDisplayName());
      if (!isCurrent()) throw new Error("The profile window is no longer active.");
      await deps.setSettings({ profileName: name }, isCurrent);
      return { name };
    },
    async setName(value: string, isCurrent: () => boolean = () => true): Promise<{ name: string }> {
      const name = validateProfileName(value);
      if (!isCurrent()) throw new Error("The profile window is no longer active.");
      await deps.setSettings({ profileName: name }, isCurrent);
      return { name };
    },
  };
}
