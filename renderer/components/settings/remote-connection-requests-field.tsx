import { Loader2 } from "lucide-react";
import { Field, Switch } from "../ui";

/** The Remote Access row that lets other computers ask to control this one. */
export function AcceptConnectionRequestsField({
  accept,
  hostLabel,
  busy,
  disabled,
  onChange,
}: {
  accept: boolean;
  hostLabel: string;
  busy: boolean;
  disabled: boolean;
  onChange: (accept: boolean) => void;
}) {
  return (
    <Field
      label="Accept connection requests"
      description={`Other computers can ask to control this ${hostLabel} only while Add device is open. Compare the code and approve each connection you started.`}
    >
      <div className="flex items-center justify-end gap-2">
        {busy ? (
          <Loader2 className="size-4 text-secondary motion-safe:animate-spin" aria-hidden="true" />
        ) : null}
        <Switch
          checked={accept}
          onCheckedChange={onChange}
          disabled={disabled}
          aria-label="Accept connection requests"
          data-live-guard="you"
        />
      </div>
    </Field>
  );
}
