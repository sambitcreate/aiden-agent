import type {
  AppearanceConfig,
  AppearancePreviewSnapshot,
} from "../../renderer/shared/appearance.js";

function fingerprint(config: AppearanceConfig): string {
  return JSON.stringify(config);
}

/**
 * Owns the newest safe appearance preview until that exact value is persisted.
 * An older save completing after a newer preview must never roll auxiliary
 * windows back to the older palette.
 */
export class AppearancePreviewState {
  private pending: AppearanceConfig | null = null;

  preview(config: AppearanceConfig): AppearanceConfig {
    this.pending = config;
    return config;
  }

  effective(persisted: AppearanceConfig): AppearanceConfig {
    return this.pending ?? persisted;
  }

  snapshot(persisted: AppearanceConfig): AppearancePreviewSnapshot {
    return {
      appearance: this.effective(persisted),
      pending: this.pending !== null,
    };
  }

  persisted(config: AppearanceConfig): AppearanceConfig {
    if (
      this.pending
      && fingerprint(this.pending) === fingerprint(config)
    ) {
      this.pending = null;
    }
    return this.pending ?? config;
  }
}

export type AppearanceChangeListener = (appearance: AppearanceConfig) => void;

/**
 * Broadcasts previewed and persisted appearance updates to renderers and notifies
 * main-process listeners (such as main window vibrancy sync).
 */
export function createAppearanceChangePublisher(
  previewState: AppearancePreviewState,
  broadcastAppearance: (appearance: AppearanceConfig) => void,
) {
  const listeners = new Set<AppearanceChangeListener>();

  function emit(appearance: AppearanceConfig): AppearanceConfig {
    broadcastAppearance(appearance);
    for (const listener of listeners) {
      listener(appearance);
    }
    return appearance;
  }

  return {
    onChange(listener: AppearanceChangeListener): () => void {
      listeners.add(listener);
      return () => {
        listeners.delete(listener);
      };
    },
    preview(config: AppearanceConfig): AppearanceConfig {
      return emit(previewState.preview(config));
    },
    persisted(config: AppearanceConfig): AppearanceConfig {
      return emit(previewState.persisted(config));
    },
  };
}
