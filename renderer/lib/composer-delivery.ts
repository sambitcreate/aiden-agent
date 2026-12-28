interface ComposerReceiver<T> {
  workspaceId?: string;
  chatId: string;
  available: () => boolean;
  receive: (payload: T) => boolean;
}

export interface ComposerRecipient<T> {
  readonly workspaceId: string | undefined;
  readonly chatId: string;
  /** A single-use receipt tied to this exact mounted composer. */
  deliver: (payload: T) => boolean;
}

/** Hands one payload to the single composer showing a workspace or chat, and acknowledges the draft write. */
export class ComposerDeliveryRegistry<T> {
  private readonly receivers = new Map<symbol, ComposerReceiver<T>>();

  register(receiver: ComposerReceiver<T>): () => void {
    const token = Symbol("composer-delivery");
    this.receivers.set(token, receiver);
    return () => {
      this.receivers.delete(token);
    };
  }

  private createRecipient(token: symbol, receiver: ComposerReceiver<T>): ComposerRecipient<T> {
    let delivered = false;
    return {
      workspaceId: receiver.workspaceId,
      chatId: receiver.chatId,
      deliver: (payload) => {
        if (delivered || this.receivers.get(token) !== receiver || !receiver.available())
          return false;
        const accepted = receiver.receive(payload);
        if (accepted) delivered = true;
        return accepted;
      },
    };
  }

  capture(workspaceId: string): ComposerRecipient<T> | null {
    if (!workspaceId) return null;
    const eligible = [...this.receivers.entries()].filter(
      ([, receiver]) => receiver.workspaceId === workspaceId && receiver.available(),
    );
    // Hidden/background composers must never race to consume the same payload.
    if (eligible.length !== 1) return null;
    const [token, receiver] = eligible[0];
    return this.createRecipient(token, receiver);
  }

  captureByChat(chatId: string): ComposerRecipient<T> | null {
    if (!chatId) return null;
    const eligible = [...this.receivers.entries()].filter(
      ([, receiver]) => receiver.chatId === chatId && receiver.available(),
    );
    if (eligible.length !== 1) return null;
    const [token, receiver] = eligible[0];
    return this.createRecipient(token, receiver);
  }
}
