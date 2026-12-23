import { ComposerDeliveryRegistry } from "./composer-delivery";

export type TextQuoteSource =
  | {
      kind: "message";
      role: "assistant" | "user";
      messageId?: string;
    }
  | {
      kind: "file";
      path: string;
    };

export interface TextQuoteInput {
  source: TextQuoteSource;
  text: string;
}

export interface TextQuote {
  id: string;
  source: TextQuoteSource;
  text: string;
  truncated?: boolean;
}

export const textQuoteDelivery = new ComposerDeliveryRegistry<TextQuoteInput>();
export const TEXT_QUOTE_UNAVAILABLE =
  "The chat composer isn't available to receive this quote right now.";
