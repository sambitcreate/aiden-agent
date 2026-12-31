import * as React from "react";
import { MAX_FORK_SUMMARY_INSTRUCTIONS_CHARS } from "../shared/chat-copy-contract";
import { Text, Textarea } from "./ui-core";
import { Dialog } from "./ui-overlays";

export interface ForkSummaryDialogProps {
  open: boolean;
  /** "edit" forks before a prompt to edit it; "fork" keeps the chosen reply. */
  kind: "fork" | "edit";
  onOpenChange: (open: boolean) => void;
  /** Create the fork. Resolve when it opened; reject to keep the dialog open. */
  onConfirm: (instructions: string | undefined) => Promise<void>;
}

/** Confirms "Fork with summary…" with an optional focus for the summary. */
export function ForkSummaryDialog({ open, kind, onOpenChange, onConfirm }: ForkSummaryDialogProps) {
  const [instructions, setInstructions] = React.useState("");
  const [busy, setBusy] = React.useState(false);
  React.useEffect(() => {
    if (open) setInstructions("");
  }, [open]);
  const tooLong = instructions.length > MAX_FORK_SUMMARY_INSTRUCTIONS_CHARS;
  const confirm = async () => {
    setBusy(true);
    try {
      await onConfirm(instructions.trim() || undefined);
      onOpenChange(false);
    } catch {
      // The caller explains the failure; keep the dialog so nothing typed is lost.
    } finally {
      setBusy(false);
    }
  };
  return (
    <Dialog
      open={open}
      onOpenChange={onOpenChange}
      title={kind === "edit" ? "Edit in fork with summary" : "Fork with summary"}
      description="The new chat keeps the conversation up to this point. Aiden summarizes what happened after it in the original chat and gives that summary to the model."
      confirmLabel="Fork"
      confirmDisabled={tooLong}
      busy={busy}
      submitOnEnter
      onConfirm={confirm}
    >
      <label className="flex flex-col gap-1.5">
        <Text variant="small-strong">Focus the summary on (optional)</Text>
        <Textarea
          value={instructions}
          onChange={(event) => setInstructions(event.target.value)}
          placeholder="For example: the decisions about the parser"
          maxLength={MAX_FORK_SUMMARY_INSTRUCTIONS_CHARS}
          aria-invalid={tooLong || undefined}
          autoFocus
        />
      </label>
    </Dialog>
  );
}
