import { ComposerDeliveryRegistry } from "./composer-delivery";

export type ReviewCommentSource = "diff" | "file";

export interface ReviewCommentContext {
  id: string;
  source: ReviewCommentSource;
  filePath: string;
  rangeLabel: string;
  comment: string;
  excerpt: string;
  fenceLanguage: string;
}

export const MAX_REVIEW_COMMENTS_PER_MESSAGE = 10;
export const MAX_REVIEW_COMMENTS_TOTAL_BYTES = 64 * 1024;

const utf8Encoder = new TextEncoder();

export function reviewCommentFileName(filePath: string): string {
  const parts = filePath.split("/");
  return parts[parts.length - 1] || filePath;
}

export function reviewCommentsRepresentationBytes(
  comments: readonly ReviewCommentContext[] | undefined,
): number {
  if (!comments || comments.length === 0) return 0;
  return utf8Encoder.encode(JSON.stringify(comments)).byteLength;
}

export interface MaterializedReviewCommentDraft {
  accepted: boolean;
  reason?: "limit" | "size";
  comment: ReviewCommentContext;
  comments: ReviewCommentContext[];
}

export function materializeReviewCommentDraft(
  comment: ReviewCommentContext,
  existing: readonly ReviewCommentContext[],
): MaterializedReviewCommentDraft {
  if (existing.length >= MAX_REVIEW_COMMENTS_PER_MESSAGE) {
    return {
      accepted: false,
      reason: "limit",
      comment,
      comments: [...existing],
    };
  }
  const nextComments = [...existing, comment];
  if (reviewCommentsRepresentationBytes(nextComments) > MAX_REVIEW_COMMENTS_TOTAL_BYTES) {
    return {
      accepted: false,
      reason: "size",
      comment,
      comments: [...existing],
    };
  }
  return {
    accepted: true,
    comment,
    comments: nextComments,
  };
}

export const reviewCommentDelivery = new ComposerDeliveryRegistry<ReviewCommentContext>();
