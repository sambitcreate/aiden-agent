/** What a staging store hands back for one chat whose artifact message was interrupted. */
interface RecoveredArtifactBase {
  chatId: string;
  createdAt: number;
  model?: string;
}

/** The staging-store surface startup recovery needs (display images and HTML artifacts). */
export interface StagedArtifactRecoveryStore<TChat, TRecovered extends RecoveredArtifactBase> {
  pendingChatIds(): Promise<readonly string[]>;
  recover(
    chats: readonly TChat[],
    append: (recovered: TRecovered) => Promise<void>,
  ): Promise<void>;
}

/** The assistant message appended for a recovered artifact, carrying it under `payloadKey`. */
export type InterruptedArtifactMessage<
  TRecovered extends RecoveredArtifactBase,
  K extends Exclude<keyof TRecovered, keyof RecoveredArtifactBase>,
> = {
  role: "assistant";
  content: "";
  createdAt: number;
  model?: string;
  providerFailure: {
    version: 1;
    category: "interrupted";
    attempts: 1;
    retryExhausted: false;
  };
} & Pick<TRecovered, K>;

export interface StagedArtifactStartupRecovery<
  TChat,
  TRecovered extends RecoveredArtifactBase,
  K extends Exclude<keyof TRecovered, keyof RecoveredArtifactBase>,
> {
  /** False when the store's staging file is unusable; recovery is then skipped. */
  available: boolean;
  store: StagedArtifactRecoveryStore<TChat, TRecovered>;
  /** Which field of the recovered record becomes the message's artifact list. */
  payloadKey: K;
  loadChat(chatId: string): Promise<TChat | null>;
  appendMessage(
    chatId: string,
    message: InterruptedArtifactMessage<TRecovered, K>,
  ): Promise<void>;
  /** Called with the failure if recovery throws; affected chats stay blocked. */
  onError(error: unknown): void;
}

/**
 * Turn artifacts staged by an interrupted turn back into an assistant message
 * marked interrupted, so their chats can continue. Never throws.
 */
export async function recoverStagedArtifactsAtStartup<
  TChat,
  TRecovered extends RecoveredArtifactBase,
  K extends Exclude<keyof TRecovered, keyof RecoveredArtifactBase>,
>(recovery: StagedArtifactStartupRecovery<TChat, TRecovered, K>): Promise<void> {
  if (!recovery.available) return;
  try {
    const loaded: (TChat | null)[] = await Promise.all(
      (await recovery.store.pendingChatIds()).map((chatId) => recovery.loadChat(chatId)),
    );
    const chats = loaded.filter((chat): chat is TChat => chat !== null);
    await recovery.store.recover(chats, async (recovered) => {
      const message = {
        role: "assistant",
        content: "",
        [recovery.payloadKey]: recovered[recovery.payloadKey],
        createdAt: recovered.createdAt,
        model: recovered.model,
        providerFailure: {
          version: 1,
          category: "interrupted",
          attempts: 1,
          retryExhausted: false,
        },
      } as InterruptedArtifactMessage<TRecovered, K>;
      await recovery.appendMessage(recovered.chatId, message);
    });
  } catch (error) {
    recovery.onError(error);
  }
}
