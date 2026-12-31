import * as React from "react";
import {
  RadioGroup as RadioGroupPrimitive,
  Select as SelectPrimitive,
  Switch as SwitchPrimitive,
} from "radix-ui";
import { Check, ChevronDown } from "lucide-react";
import { cn } from "../lib/ui-utils";
import { useLiveGuardAttributes } from "./live-guard";
import { useFieldControl } from "./ui-core";
import { focusMovedAway, menuContentClass, menuItemClass, useRootLayer } from "./ui-overlay-core";

export function Select(props: React.ComponentProps<typeof SelectPrimitive.Root>) {
  return <SelectPrimitive.Root {...props} {...useRootLayer(props, "menu")} />;
}

export function SelectValue({
  className,
  ref,
  ...props
}: React.ComponentPropsWithRef<typeof SelectPrimitive.Value>) {
  return (
    <SelectPrimitive.Value
      ref={ref}
      className={cn("min-w-0 flex-1 truncate text-left", className)}
      {...props}
    />
  );
}

export function SelectTrigger({
  className,
  children,
  size,
  ref,
  id,
  "aria-label": ariaLabel,
  "aria-labelledby": ariaLabelledBy,
  "aria-describedby": ariaDescribedBy,
  "aria-invalid": ariaInvalid,
  ...props
}: React.ComponentPropsWithRef<typeof SelectPrimitive.Trigger> & { size?: "small" }) {
  const fieldProps = useFieldControl({
    id,
    "aria-label": ariaLabel,
    "aria-labelledby": ariaLabelledBy,
    "aria-describedby": ariaDescribedBy,
    "aria-invalid": ariaInvalid,
  });
  return (
    <SelectPrimitive.Trigger
      ref={ref}
      className={cn(
        "flex w-full min-w-0 items-center justify-between gap-2 rounded-control border border-field bg-input px-3 text-regular outline-none transition-[background-color,border-color,box-shadow,opacity] duration-(--motion-duration) ease-standard hover:border-primary/30 focus:bg-control disabled:cursor-not-allowed disabled:opacity-45",
        size === "small" ? "min-h-7 rounded-menu px-2 py-0.5" : "min-h-8 py-1",
        className,
      )}
      {...props}
      id={fieldProps.id}
      aria-label={ariaLabel}
      aria-labelledby={fieldProps["aria-labelledby"]}
      aria-describedby={fieldProps["aria-describedby"]}
      aria-invalid={fieldProps["aria-invalid"]}
    >
      {children}
      <SelectPrimitive.Icon className="shrink-0">
        <ChevronDown className="size-4 text-tertiary" />
      </SelectPrimitive.Icon>
    </SelectPrimitive.Trigger>
  );
}

export function SelectContent({
  className,
  children,
  position = "popper",
  onCloseAutoFocus,
  ref,
  ...props
}: React.ComponentPropsWithRef<typeof SelectPrimitive.Content>) {
  const liveGuard = useLiveGuardAttributes(props);
  return (
    <SelectPrimitive.Portal>
      <SelectPrimitive.Content
        ref={ref}
        data-slot="popover-content"
        position={position}
        className={cn(
          menuContentClass,
          "max-h-72 origin-[var(--radix-select-content-transform-origin)]",
          className,
        )}
        {...props}
        {...liveGuard}
        onCloseAutoFocus={(event) => {
          onCloseAutoFocus?.(event);
          if (!event.defaultPrevented && focusMovedAway(event)) event.preventDefault();
        }}
      >
        <SelectPrimitive.Viewport className="p-1">{children}</SelectPrimitive.Viewport>
      </SelectPrimitive.Content>
    </SelectPrimitive.Portal>
  );
}

export function SelectItem({
  className,
  children,
  ref,
  ...props
}: React.ComponentPropsWithRef<typeof SelectPrimitive.Item>) {
  return (
    <SelectPrimitive.Item ref={ref} className={cn(menuItemClass, "pl-7", className)} {...props}>
      <span className="absolute left-2">
        <SelectPrimitive.ItemIndicator>
          <Check className="size-3.5" />
        </SelectPrimitive.ItemIndicator>
      </span>
      <SelectPrimitive.ItemText>{children}</SelectPrimitive.ItemText>
    </SelectPrimitive.Item>
  );
}

export function Switch({
  className,
  ref,
  id,
  "aria-label": ariaLabel,
  "aria-labelledby": ariaLabelledBy,
  "aria-describedby": ariaDescribedBy,
  "aria-invalid": ariaInvalid,
  ...props
}: React.ComponentPropsWithRef<typeof SwitchPrimitive.Root>) {
  const fieldProps = useFieldControl({
    id,
    "aria-label": ariaLabel,
    "aria-labelledby": ariaLabelledBy,
    "aria-describedby": ariaDescribedBy,
    "aria-invalid": ariaInvalid,
  });
  return (
    <SwitchPrimitive.Root
      ref={ref}
      className={cn(
        "relative inline-flex h-6 w-10 shrink-0 items-center overflow-visible rounded-pill bg-control-hover shadow-control-pressed outline-none transition-[background-color,box-shadow,opacity] duration-(--motion-duration) ease-standard hover:bg-control-active focus-visible:bg-control-active focus-visible:outline-none data-[state=checked]:bg-fill-accent data-[state=checked]:shadow-control data-[state=checked]:hover:bg-fill-accent-hover data-[state=checked]:focus-visible:bg-fill-accent-hover disabled:pointer-events-none disabled:opacity-45",
        className,
      )}
      {...props}
      id={fieldProps.id}
      aria-label={ariaLabel}
      aria-labelledby={fieldProps["aria-labelledby"]}
      aria-describedby={fieldProps["aria-describedby"]}
      aria-invalid={fieldProps["aria-invalid"]}
    >
      {/* check-aiden-rules: allow no-raw-color-literal the off thumb stays white in every theme, like the system switch; bg-popover vanished on the Dark track */}
      <SwitchPrimitive.Thumb className="pointer-events-none block size-5 shrink-0 translate-x-0.5 rounded-pill bg-white shadow-control transition-[background-color,transform] duration-(--motion-duration) ease-standard data-[state=checked]:translate-x-[18px] data-[state=checked]:bg-fill-accent-foreground" />
    </SwitchPrimitive.Root>
  );
}

export function RadioGroup({
  className,
  orientation,
  ref,
  ...props
}: React.ComponentPropsWithRef<typeof RadioGroupPrimitive.Root> & {
  orientation?: "horizontal" | "vertical";
}) {
  return (
    <RadioGroupPrimitive.Root
      ref={ref}
      className={cn("flex gap-3", orientation === "vertical" && "flex-col", className)}
      {...props}
    />
  );
}

export function RadioGroupItem({
  className,
  ref,
  ...props
}: React.ComponentPropsWithRef<typeof RadioGroupPrimitive.Item>) {
  return (
    <RadioGroupPrimitive.Item
      ref={ref}
      className={cn(
        "grid size-4 place-items-center rounded-full border-0 bg-control-hover shadow-control-pressed outline-none transition-[background-color,box-shadow,opacity] duration-(--motion-duration) ease-standard hover:bg-control-active focus-visible:outline-none data-[state=checked]:bg-fill-accent data-[state=checked]:shadow-control disabled:pointer-events-none disabled:opacity-45",
        className,
      )}
      {...props}
    >
      <RadioGroupPrimitive.Indicator className="size-1.5 rounded-full bg-fill-accent-foreground" />
    </RadioGroupPrimitive.Item>
  );
}

export type RadioChoiceCardProps = Omit<React.LabelHTMLAttributes<HTMLLabelElement>, "title"> & {
  ref?: React.Ref<HTMLLabelElement>;
  value: string;
  title: React.ReactNode;
  description?: React.ReactNode;
  /** Optional inline badge or status chip beside the title. */
  badge?: React.ReactNode;
  /** Optional trailing slot aligned to the end of the card. */
  trailing?: React.ReactNode;
  disabled?: boolean;
  radioProps?: Omit<
    React.ComponentPropsWithRef<typeof RadioGroupPrimitive.Item>,
    "value" | "disabled"
  >;
};

/**
 * Borderless radio choice card for use inside `RadioGroup`. Communicates
 * selection through `RadioGroupItem` and `bg-list-selection`, never decorative
 * borders or stacked focus rings.
 */
export function RadioChoiceCard({
  value,
  title,
  description,
  badge,
  trailing,
  disabled,
  radioProps,
  className,
  children,
  ref,
  ...props
}: RadioChoiceCardProps) {
  return (
    <label
      ref={ref}
      className={cn(
        "flex min-w-0 cursor-default items-start gap-3 rounded-card bg-well px-3.5 py-3 transition-colors duration-(--motion-duration) ease-standard hover:bg-list-hover has-[>[data-state=checked]]:bg-list-selection has-[>[data-disabled]]:pointer-events-none has-[>[data-disabled]]:opacity-45",
        className,
      )}
      {...props}
    >
      <RadioGroupItem
        value={value}
        disabled={disabled}
        {...radioProps}
        className={cn("mt-0.5 shrink-0", radioProps?.className)}
      />
      <span className="min-w-0 flex-1">
        <span className="flex flex-wrap items-center gap-2">
          <span className="min-w-0 text-strong font-medium text-primary">{title}</span>
          {badge}
        </span>
        {description ? (
          <span className="mt-0.5 block text-small text-secondary">{description}</span>
        ) : null}
        {children}
      </span>
      {trailing ? <span className="inline-flex shrink-0 items-center">{trailing}</span> : null}
    </label>
  );
}
