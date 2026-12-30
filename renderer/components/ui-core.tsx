import * as React from "react";
import { Label as LabelPrimitive, Separator as SeparatorPrimitive, Slot } from "radix-ui";
import { ChevronDown } from "lucide-react";
import { reportRendererDiagnostic } from "../lib/dev-log";
import { cn } from "../lib/ui-utils";

type ButtonProps = React.ButtonHTMLAttributes<HTMLButtonElement> & {
  ref?: React.Ref<HTMLButtonElement>;
  variant?:
    | "filled"
    | "muted"
    | "transparent"
    | "glass"
    | "toolbar"
    | "bar"
    | "glassAccent"
    | "accent"
    | "destructive";
  size?: "small" | "medium" | "large";
  iconOnly?: boolean;
  asChild?: boolean;
  pressFeedback?: boolean;
};

export function Button({
  className,
  variant = "filled",
  size = "medium",
  iconOnly,
  asChild,
  pressFeedback = false,
  type = "button",
  ref,
  ...props
}: ButtonProps) {
  const Component = asChild ? Slot.Root : "button";
  return (
    <Component
      ref={ref}
      type={asChild ? undefined : type}
      data-slot="button"
      // Aiden Live asks the user before pressing a destructive button.
      data-live-guard={variant === "destructive" ? "confirm" : undefined}
      className={cn(
        "dimmable inline-flex shrink-0 cursor-default items-center justify-center whitespace-nowrap border-0 text-strong outline-none transition-[background-color,color,box-shadow,opacity,transform,scale,translate] duration-(--motion-duration) ease-standard focus-visible:outline-none disabled:pointer-events-none disabled:opacity-45 motion-reduce:transform-none [&_svg:not([class*='size-'])]:size-4",
        pressFeedback && "button-press-feedback",
        "rounded-button",
        size === "small" && (iconOnly ? "h-7 w-7 gap-1.5" : "min-h-7 gap-1.5 px-3 py-0.5"),
        size === "medium" &&
          (iconOnly
            ? "h-8 w-8 gap-1.5 [&_svg:not([class*='size-'])]:size-4.5"
            : "min-h-8 gap-1.5 px-4 py-0.5 [&_svg:not([class*='size-'])]:size-4.5"),
        size === "large" &&
          (iconOnly
            ? "h-9 w-9 gap-2 [&_svg:not([class*='size-'])]:size-5"
            : "min-h-9 gap-2 px-5 py-1 [&_svg:not([class*='size-'])]:size-5"),
        iconOnly && "aspect-square px-0",
        variant === "filled" &&
          "bg-control text-primary shadow-control hover:bg-control-hover hover:shadow-control-hover active:bg-control-active active:shadow-control-pressed focus-visible:bg-control-active",
        variant === "muted" &&
          "bg-control/50 text-primary hover:bg-control active:bg-control-hover active:shadow-control-pressed focus-visible:bg-control",
        variant === "transparent" &&
          "bg-transparent text-primary hover:bg-list-hover active:bg-list-selection focus-visible:bg-list-selection",
        variant === "glass" &&
          "glass-surface text-primary shadow-control hover:bg-control/70 hover:shadow-control-hover active:bg-control-active active:shadow-control-pressed focus-visible:bg-control-active",
        variant === "toolbar" &&
          "glass-surface text-toolbar-icon shadow-control hover:bg-control/70 hover:shadow-control-hover active:bg-control-active active:shadow-control-pressed focus-visible:bg-control-active",
        // Quiet top-bar action: no fill at rest, a soft fill on hover, and the
        // list selection fill while its surface is open (aria-pressed/expanded).
        variant === "bar" &&
          "bg-transparent text-toolbar-icon hover:bg-list-hover hover:text-primary active:bg-list-selection aria-pressed:bg-list-selection aria-pressed:text-primary aria-expanded:bg-list-selection aria-expanded:text-primary focus-visible:bg-list-hover",
        (variant === "accent" || variant === "glassAccent") &&
          "bg-fill-accent text-fill-accent-foreground shadow-control hover:bg-fill-accent-hover hover:shadow-control-hover active:bg-fill-accent-active active:shadow-control-pressed focus-visible:bg-fill-accent-hover",
        variant === "destructive" &&
          "bg-fill-danger text-fill-danger-foreground shadow-control hover:bg-fill-danger-hover hover:shadow-control-hover active:bg-fill-danger-active active:shadow-control-pressed focus-visible:bg-fill-danger-hover",
        className,
      )}
      {...props}
    />
  );
}

const useIsomorphicLayoutEffect =
  typeof window !== "undefined" ? React.useLayoutEffect : React.useEffect;

interface RegisteredFieldControl {
  key: string;
  id?: string;
  labelledExplicitly: boolean;
}

interface FieldControlContextValue {
  controlId: string;
  labelId?: string;
  descriptionId?: string;
  errorId?: string;
  singleControlKey?: string;
  nativeLabelControlKey?: string;
  registerControl: (key: string, id: string | undefined, labelledExplicitly: boolean) => () => void;
}

const FieldControlContext = React.createContext<FieldControlContextValue | null>(null);

function mergeDescribedBy(...values: Array<string | undefined>): string | undefined {
  const tokens: string[] = [];
  for (const value of values) {
    if (!value) continue;
    for (const token of value.trim().split(/\s+/u)) {
      if (token && !tokens.includes(token)) tokens.push(token);
    }
  }
  return tokens.length > 0 ? tokens.join(" ") : undefined;
}

/**
 * Connects a single labelable form control (`Input`, `Textarea`, `SelectTrigger`, `Switch`)
 * to its enclosing `Field` label, description, and error unless the caller provides explicit overrides.
 */
export function useFieldControl(props: {
  id?: string;
  "aria-label"?: string;
  "aria-labelledby"?: string;
  "aria-describedby"?: string;
  "aria-invalid"?: React.AriaAttributes["aria-invalid"];
}): {
  id?: string;
  "aria-labelledby"?: string;
  "aria-describedby"?: string;
  "aria-invalid"?: React.AriaAttributes["aria-invalid"];
} {
  const field = React.useContext(FieldControlContext);
  const controlKey = React.useId();
  const hasExplicitLabel =
    props["aria-label"] !== undefined || props["aria-labelledby"] !== undefined;
  const registerControl = field?.registerControl;

  useIsomorphicLayoutEffect(() => {
    if (!registerControl) return undefined;
    return registerControl(controlKey, props.id, hasExplicitLabel);
  }, [registerControl, controlKey, props.id, hasExplicitLabel]);

  if (!field) {
    return {
      id: props.id,
      "aria-labelledby": props["aria-labelledby"],
      "aria-describedby": props["aria-describedby"],
      "aria-invalid": props["aria-invalid"],
    };
  }

  const isSingleControl = field.singleControlKey === controlKey;
  const namedByNativeLabel = field.nativeLabelControlKey === controlKey;
  // An explicit id lets a caller wire its own <Label htmlFor> inside a compound Field.
  const hasExplicitId = props.id !== undefined;

  return {
    id: props.id ?? (isSingleControl ? field.controlId : undefined),
    "aria-labelledby":
      props["aria-labelledby"] ??
      (!hasExplicitLabel && !namedByNativeLabel && !hasExplicitId ? field.labelId : undefined),
    // Single-control rows describe the control (error first, then description); group rows describe the group once.
    "aria-describedby": mergeDescribedBy(
      isSingleControl ? field.errorId : undefined,
      isSingleControl ? field.descriptionId : undefined,
      props["aria-describedby"],
    ),
    "aria-invalid": props["aria-invalid"] ?? (isSingleControl && field.errorId ? true : undefined),
  };
}

export function Input({
  className,
  ref,
  id,
  "aria-label": ariaLabel,
  "aria-labelledby": ariaLabelledBy,
  "aria-describedby": ariaDescribedBy,
  "aria-invalid": ariaInvalid,
  ...props
}: React.InputHTMLAttributes<HTMLInputElement> & { ref?: React.Ref<HTMLInputElement> }) {
  const fieldProps = useFieldControl({
    id,
    "aria-label": ariaLabel,
    "aria-labelledby": ariaLabelledBy,
    "aria-describedby": ariaDescribedBy,
    "aria-invalid": ariaInvalid,
  });
  return (
    <input
      ref={ref}
      className={cn(
        "h-8 w-full rounded-control border border-field bg-input px-3 text-regular text-primary outline-none transition-[background-color,border-color,box-shadow,opacity] duration-(--motion-duration) ease-standard placeholder:text-secondary hover:border-primary/30 focus:bg-control disabled:cursor-not-allowed disabled:opacity-45 aria-invalid:bg-status-red-surface",
        className,
      )}
      {...props}
      id={fieldProps.id}
      aria-label={ariaLabel}
      aria-labelledby={fieldProps["aria-labelledby"]}
      aria-describedby={fieldProps["aria-describedby"]}
      aria-invalid={fieldProps["aria-invalid"]}
    />
  );
}

type TextareaProps = React.TextareaHTMLAttributes<HTMLTextAreaElement> & {
  ref?: React.Ref<HTMLTextAreaElement>;
  density?: "default" | "compact";
};

export function Textarea({
  className,
  density = "default",
  ref,
  id,
  "aria-label": ariaLabel,
  "aria-labelledby": ariaLabelledBy,
  "aria-describedby": ariaDescribedBy,
  "aria-invalid": ariaInvalid,
  ...props
}: TextareaProps) {
  const fieldProps = useFieldControl({
    id,
    "aria-label": ariaLabel,
    "aria-labelledby": ariaLabelledBy,
    "aria-describedby": ariaDescribedBy,
    "aria-invalid": ariaInvalid,
  });
  return (
    <textarea
      ref={ref}
      className={cn(
        "field-sizing-content w-full resize-none rounded-control border border-field bg-input px-3 py-2 text-regular text-primary outline-none transition-[background-color,border-color,box-shadow,opacity] duration-(--motion-duration) ease-standard placeholder:text-secondary hover:border-primary/30 focus:bg-control disabled:cursor-not-allowed disabled:opacity-45 aria-invalid:bg-status-red-surface",
        density === "compact" ? "min-h-7" : "min-h-16",
        className,
      )}
      {...props}
      id={fieldProps.id}
      aria-label={ariaLabel}
      aria-labelledby={fieldProps["aria-labelledby"]}
      aria-describedby={fieldProps["aria-describedby"]}
      aria-invalid={fieldProps["aria-invalid"]}
    />
  );
}

type TextProps = React.HTMLAttributes<HTMLElement> & {
  ref?: React.Ref<HTMLElement>;
  as?: keyof React.JSX.IntrinsicElements;
  variant?:
    | "heading1"
    | "heading2"
    | "large-strong"
    | "strong"
    | "regular"
    | "small"
    | "small-strong"
    | "mini";
  color?: "primary" | "secondary" | "tertiary" | "quaternary" | "red" | "status-red";
  truncate?: boolean;
};

export function Text({
  as = "span",
  variant = "regular",
  color = "primary",
  truncate,
  className,
  ...props
}: TextProps) {
  const Component = as as React.ElementType;
  return (
    <Component
      className={cn(
        variant === "heading1" && "text-heading1 font-semibold",
        variant === "heading2" && "text-heading2 font-semibold",
        variant === "large-strong" && "text-large-strong font-medium",
        variant === "strong" && "text-strong font-medium",
        variant === "regular" && "text-regular",
        variant === "small" && "text-small",
        variant === "small-strong" && "text-small-strong font-medium",
        variant === "mini" && "text-mini",
        color === "primary" && "text-primary",
        color === "secondary" && "text-secondary",
        color === "tertiary" && "text-tertiary",
        color === "quaternary" && "text-quaternary",
        (color === "red" || color === "status-red") && "text-status-red",
        truncate && "truncate",
        className,
      )}
      {...props}
    />
  );
}

export function InlineMetadata({ className, ...props }: React.HTMLAttributes<HTMLSpanElement>) {
  return <span className={cn("text-mini text-tertiary", className)} {...props} />;
}

export type BadgeColor = "gray" | "green" | "red" | "blue" | "warning";
export type BadgeSize = "default" | "compact";

export function Badge({
  color = "gray",
  size = "default",
  icon,
  className,
  children,
  ...props
}: Omit<React.HTMLAttributes<HTMLSpanElement>, "color"> & {
  color?: BadgeColor;
  size?: BadgeSize;
  icon?: React.ReactNode;
}) {
  return (
    <span
      className={cn(
        "inline-flex shrink-0 items-center whitespace-nowrap rounded-pill border-0 bg-control",
        size === "compact"
          ? "min-h-4.5 gap-1 px-1.5 py-0.5 text-mini font-medium"
          : "min-h-6 gap-1.5 px-2 py-0.5 text-small-strong",
        color === "green" && "bg-status-green-surface text-status-green",
        color === "red" && "bg-status-red-surface text-status-red",
        color === "blue" && "bg-status-accent-surface text-status-accent",
        color === "warning" && "bg-status-warning-surface text-status-warning",
        className,
      )}
      {...props}
    >
      {icon ? (
        <span
          className={cn(
            "inline-flex shrink-0",
            size === "compact" ? "[&_svg]:size-3" : "[&_svg]:size-3.5",
          )}
          aria-hidden="true"
        >
          {icon}
        </span>
      ) : null}
      {children}
    </span>
  );
}

export function Callout({
  color,
  className,
  ...props
}: React.HTMLAttributes<HTMLDivElement> & {
  color?: "gray" | "green" | "red" | "blue" | "warning" | (string & {});
}) {
  return (
    <div
      className={cn(
        "flex min-w-0 flex-col gap-1 break-words rounded-card bg-well p-3",
        color === "red" &&
          "bg-status-red-surface text-status-red [&_.text-red]:text-status-red [&_.text-support-red]:text-status-red",
        color === "green" && "bg-status-green-surface text-status-green",
        color === "blue" && "bg-status-accent-surface text-status-accent",
        color === "warning" && "bg-status-warning-surface text-status-warning",
        className,
      )}
      {...props}
    />
  );
}

export function EmptyState({
  title,
  description,
  action,
  placement,
  role,
  className,
}: {
  title: React.ReactNode;
  description?: React.ReactNode;
  /** Next step for the user, usually a single shared `Button`. */
  action?: React.ReactNode;
  placement?: "inline";
  /** `alert` for failure states that should be announced when they appear. */
  role?: "alert" | "status";
  className?: string;
}) {
  return (
    <div
      role={role}
      className={cn(
        "flex flex-col items-center justify-center px-6 py-10 text-center",
        placement === "inline" && "py-6",
        className,
      )}
    >
      <Text variant="strong">{title}</Text>
      {description ? (
        <Text variant="small" color="secondary" className="mt-1 max-w-sm">
          {description}
        </Text>
      ) : null}
      {action ? <div className="mt-4 flex items-center justify-center gap-2">{action}</div> : null}
    </div>
  );
}

export function Status({
  variant,
  className,
  ...props
}: React.HTMLAttributes<HTMLSpanElement> & { variant?: "error" }) {
  return (
    <span
      className={cn(
        "inline-flex min-h-6 shrink-0 items-center whitespace-nowrap rounded-pill bg-control px-2 py-0.5 text-small-strong",
        variant === "error" && "bg-status-red-surface text-status-red",
        className,
      )}
      {...props}
    />
  );
}

export function Separator({
  className,
  orientation = "horizontal",
  ref,
  ...props
}: React.ComponentPropsWithRef<typeof SeparatorPrimitive.Root>) {
  return (
    <SeparatorPrimitive.Root
      ref={ref}
      orientation={orientation}
      className={cn(
        "shrink-0 bg-separator",
        orientation === "horizontal" ? "h-px w-full" : "h-full w-px",
        className,
      )}
      {...props}
    />
  );
}

export function Label({
  className,
  ref,
  ...props
}: React.ComponentPropsWithRef<typeof LabelPrimitive.Root>) {
  return (
    <LabelPrimitive.Root
      ref={ref}
      className={cn("inline-flex items-center gap-2 text-regular text-primary", className)}
      {...props}
    />
  );
}

export function FieldSet({
  title,
  hint,
  action,
  className,
  children,
}: React.PropsWithChildren<{
  title?: React.ReactNode;
  /** An `InfoHint` beside the title, kept out of the heading's accessible name. */
  hint?: React.ReactNode;
  /** A control for the whole group, at the end of the heading row. */
  action?: React.ReactNode;
  className?: string;
}>) {
  return (
    <section className={cn("settings-group @container mb-7", className)}>
      {title ? (
        <div className="settings-group-header mb-3 flex items-center gap-1.5 px-4">
          <h2 className="settings-group-title text-large-strong text-primary">{title}</h2>
          {hint}
          {action ? <div className="ml-auto shrink-0">{action}</div> : null}
        </div>
      ) : null}
      <div className="settings-group-card overflow-visible rounded-card bg-well">{children}</div>
    </section>
  );
}

const INTERACTIVE_TAGS = new Set([
  "a",
  "button",
  "details",
  "embed",
  "fieldset",
  "iframe",
  "input",
  "label",
  "object",
  "option",
  "select",
  "summary",
  "textarea",
]);
const INTERACTIVE_ROLES = new Set([
  "button",
  "checkbox",
  "combobox",
  "link",
  "menuitem",
  "option",
  "radio",
  "searchbox",
  "slider",
  "spinbutton",
  "switch",
  "tab",
  "textbox",
]);

function hasInteractiveElement(node: React.ReactNode): boolean {
  if (Array.isArray(node)) return node.some(hasInteractiveElement);
  if (!React.isValidElement(node)) return false;
  const props = node.props as {
    children?: React.ReactNode;
    role?: string;
    tabIndex?: number;
    contentEditable?: boolean | "true" | "false" | "inherit";
  };
  if (node.type === React.Fragment) return hasInteractiveElement(props.children);
  if (typeof node.type === "string") {
    if (INTERACTIVE_TAGS.has(node.type)) return true;
    if (props.role && INTERACTIVE_ROLES.has(props.role)) return true;
    if (typeof props.tabIndex === "number" && props.tabIndex >= 0) return true;
    if (props.contentEditable === true || props.contentEditable === "true") {
      return true;
    }
    return hasInteractiveElement(props.children);
  }
  // Composite components (Button, Label, InfoHint, or wrappers like a service hint)
  // may render interactive markup, so keep the outer field label a non-label group.
  return true;
}

export function Field({
  label,
  hint,
  description,
  error,
  orientation = "horizontal",
  className,
  children,
}: React.PropsWithChildren<{
  label?: React.ReactNode;
  /** An `InfoHint` beside the label, kept out of the row's accessible name. */
  hint?: React.ReactNode;
  description?: React.ReactNode;
  /** Validation error rendered with `role="alert"` and linked to the field control or group. */
  error?: React.ReactNode;
  orientation?: "horizontal" | "vertical";
  className?: string;
}>) {
  const controlId = React.useId();
  const labelId = React.useId();
  const descriptionId = React.useId();
  const errorId = React.useId();
  const [registeredControls, setRegisteredControls] = React.useState<RegisteredFieldControl[]>([]);

  const registerControl = React.useCallback(
    (key: string, id: string | undefined, labelledExplicitly: boolean) => {
      setRegisteredControls((prev) => {
        const existing = prev.find((entry) => entry.key === key);
        if (existing && existing.id === id && existing.labelledExplicitly === labelledExplicitly) {
          return prev;
        }
        return existing
          ? prev.map((entry) => (entry.key === key ? { key, id, labelledExplicitly } : entry))
          : [...prev, { key, id, labelledExplicitly }];
      });
      return () => {
        setRegisteredControls((prev) => prev.filter((entry) => entry.key !== key));
      };
    },
    [],
  );

  const singleControl = registeredControls.length === 1 ? registeredControls[0] : undefined;
  const nativeLabelControl =
    label && singleControl && !singleControl.labelledExplicitly && !hasInteractiveElement(label)
      ? singleControl
      : undefined;
  const hasLabel = Boolean(label);
  const hasDescription = Boolean(description);
  const hasError = Boolean(error);
  const fieldContext = React.useMemo<FieldControlContextValue>(
    () => ({
      controlId,
      labelId: hasLabel ? labelId : undefined,
      descriptionId: hasDescription ? descriptionId : undefined,
      errorId: hasError ? errorId : undefined,
      singleControlKey: singleControl?.key,
      nativeLabelControlKey: nativeLabelControl?.key,
      registerControl,
    }),
    [
      controlId,
      hasLabel,
      labelId,
      hasDescription,
      descriptionId,
      hasError,
      errorId,
      singleControl?.key,
      nativeLabelControl?.key,
      registerControl,
    ],
  );
  const groupDescribedBy = !singleControl
    ? mergeDescribedBy(hasError ? errorId : undefined, hasDescription ? descriptionId : undefined)
    : undefined;

  return (
    <FieldControlContext.Provider value={fieldContext}>
      <div
        role={label ? "group" : undefined}
        aria-labelledby={label ? labelId : undefined}
        aria-describedby={groupDescribedBy}
        className={cn(
          "settings-field relative p-4 after:absolute after:inset-x-4 after:bottom-0 after:h-px after:bg-separator last:after:hidden",
          orientation === "horizontal"
            ? "settings-field-horizontal grid min-h-12 grid-cols-[minmax(120px,0.8fr)_minmax(160px,1.2fr)] items-center gap-5 has-[[role=switch]]:grid-cols-[minmax(0,1fr)_auto] @max-[540px]:grid-cols-1 @max-[540px]:items-start @max-[540px]:has-[[role=switch]]:grid-cols-[minmax(0,1fr)_auto] @max-[540px]:has-[[role=switch]]:items-center @max-[540px]:gap-2"
            : "flex flex-col gap-3",
          className,
        )}
      >
        {label || description || orientation === "horizontal" ? (
          <div className="min-w-0">
            {label ? (
              <div className="flex items-center gap-1.5">
                {nativeLabelControl ? (
                  <label
                    htmlFor={nativeLabelControl.id ?? controlId}
                    id={labelId}
                    className="min-w-0 text-strong text-primary"
                  >
                    {label}
                  </label>
                ) : (
                  <div id={labelId} className="min-w-0 text-strong text-primary">
                    {label}
                  </div>
                )}
                {hint}
              </div>
            ) : null}
            {description ? (
              <div id={descriptionId} className="mt-0.5 max-w-[34rem] text-small text-secondary">
                {description}
              </div>
            ) : null}
          </div>
        ) : null}
        <div className="settings-field-control min-w-0">
          {children}
          {hasError ? (
            <Text
              as="p"
              id={errorId}
              variant="small"
              color="status-red"
              role="alert"
              className="mt-1.5"
            >
              {error}
            </Text>
          ) : null}
        </div>
      </div>
    </FieldControlContext.Provider>
  );
}

export type FieldRowButtonProps = Omit<React.ButtonHTMLAttributes<HTMLButtonElement>, "title"> & {
  ref?: React.Ref<HTMLButtonElement>;
  /** Optional leading icon or avatar. */
  leading?: React.ReactNode;
  /** Primary row label. */
  title?: React.ReactNode;
  /** Supporting copy below the title. */
  description?: React.ReactNode;
  /** Trailing metadata, badge, or chevron. */
  trailing?: React.ReactNode;
};

/**
 * Flush full-width clickable row inside a `FieldSet` card. Opts out of global
 * button squircle rounding via `data-shape="flush"`, inherits the card radius
 * on first/last rows, draws an inset bottom separator, and keeps keyboard focus
 * cleanly inset (`--keyboard-focus-offset: -2px`).
 */
export function FieldRowButton({
  leading,
  title,
  description,
  trailing,
  type = "button",
  className,
  children,
  ref,
  ...props
}: FieldRowButtonProps) {
  return (
    <button
      ref={ref}
      type={type}
      data-shape="flush"
      className={cn(
        "relative flex min-h-14 w-full min-w-0 cursor-default items-center gap-3 px-4 py-3 text-left text-regular text-primary outline-none transition-colors duration-(--motion-duration) ease-standard hover:bg-list-hover active:bg-list-selection disabled:pointer-events-none disabled:opacity-45 [--keyboard-focus-offset:-2px] first:rounded-t-[var(--settings-card-radius,var(--radius-card))]! last:rounded-b-[var(--settings-card-radius,var(--radius-card))]! after:pointer-events-none after:absolute after:inset-x-4 after:bottom-0 after:h-px after:bg-separator last:after:hidden",
        className,
      )}
      {...props}
    >
      {children ?? (
        <>
          {leading ? (
            <span className="inline-flex shrink-0 items-center text-secondary">{leading}</span>
          ) : null}
          <span className="min-w-0 flex-1">
            {title ? (
              <span className="block truncate text-strong font-medium text-primary">{title}</span>
            ) : null}
            {description ? (
              <span className="mt-0.5 block truncate text-small text-secondary">{description}</span>
            ) : null}
          </span>
          {trailing ? (
            <span className="inline-flex shrink-0 items-center gap-1.5 text-small text-secondary">
              {trailing}
            </span>
          ) : null}
        </>
      )}
    </button>
  );
}

/**
 * A grouped card that folds away reference controls behind a summary row. The
 * contents stay mounted, so a half-filled form survives closing it.
 *
 * `defaultOpen` may turn true after mount, when the state it depends on loads
 * late. The fold then opens, unless the person has already used it, and it stays
 * open if that state later clears, unless `followDefaultOpen` asks it to close
 * again with that state.
 */
export function SettingsDisclosure({
  title,
  summary,
  description,
  badge,
  trailing,
  action,
  open: controlledOpen,
  onOpenChange,
  defaultOpen = false,
  variant = "card",
  followDefaultOpen = false,
  className,
  children,
}: React.PropsWithChildren<{
  title: string;
  summary?: React.ReactNode;
  /** Supporting copy at the top of the open fold. */
  description?: React.ReactNode;
  /** A status chip after the title, shown open or closed. */
  badge?: React.ReactNode;
  /** Trailing metadata or badge shown before the chevron. */
  trailing?: React.ReactNode;
  /** An optional interactive action placed before the chevron in the summary row. */
  action?: React.ReactNode;
  /** Controlled open state; pair with `onOpenChange`. */
  open?: boolean;
  onOpenChange?: (open: boolean) => void;
  defaultOpen?: boolean;
  /** "card" is a standalone settings card; "inset" sits inside a card, dialog or sheet. */
  variant?: "card" | "inset";
  /** Follow `defaultOpen` clearing as well, until the person toggles the fold. */
  followDefaultOpen?: boolean;
  className?: string;
}>) {
  const panelId = React.useId();
  const [uncontrolledOpen, setUncontrolledOpen] = React.useState(defaultOpen);
  const [touched, setTouched] = React.useState(false);
  if (controlledOpen === undefined && !touched) {
    if (defaultOpen && !uncontrolledOpen) setUncontrolledOpen(true);
    else if (followDefaultOpen && !defaultOpen && uncontrolledOpen) setUncontrolledOpen(false);
  }
  const open = controlledOpen ?? uncontrolledOpen;
  const toggle = () => {
    const next = !open;
    if (controlledOpen === undefined) {
      setTouched(true);
      setUncontrolledOpen(next);
    }
    onOpenChange?.(next);
  };
  const inset = variant === "inset";
  const headerCornerClass = inset
    ? open
      ? "group-first:rounded-t-[var(--settings-card-radius,var(--radius-card))] rounded-b-none"
      : "group-first:rounded-t-[var(--settings-card-radius,var(--radius-card))] group-last:rounded-b-[var(--settings-card-radius,var(--radius-card))]"
    : open
      ? "rounded-t-[var(--settings-card-radius,var(--radius-card))] rounded-b-none"
      : "rounded-[var(--settings-card-radius,var(--radius-card))]";
  const triggerCornerClass = inset
    ? open
      ? action
        ? "group-first:rounded-tl-[var(--settings-card-radius,var(--radius-card))]! rounded-b-none!"
        : "group-first:rounded-t-[var(--settings-card-radius,var(--radius-card))]! rounded-b-none!"
      : action
        ? "group-first:rounded-tl-[var(--settings-card-radius,var(--radius-card))]! group-last:rounded-bl-[var(--settings-card-radius,var(--radius-card))]!"
        : "group-first:rounded-t-[var(--settings-card-radius,var(--radius-card))]! group-last:rounded-b-[var(--settings-card-radius,var(--radius-card))]!"
    : open
      ? action
        ? "rounded-tl-[var(--settings-card-radius,var(--radius-card))]! rounded-b-none!"
        : "rounded-t-[var(--settings-card-radius,var(--radius-card))]! rounded-b-none!"
      : action
        ? "rounded-l-[var(--settings-card-radius,var(--radius-card))]!"
        : "rounded-[var(--settings-card-radius,var(--radius-card))]!";
  return (
    <div
      data-state={open ? "open" : "closed"}
      className={cn(
        inset
          ? "group relative overflow-visible after:pointer-events-none after:absolute after:inset-x-4 after:bottom-0 after:h-px after:bg-separator last:after:hidden"
          : "settings-card @container group mb-7 overflow-visible rounded-card bg-well",
        className,
      )}
    >
      <div
        className={cn(
          "relative flex items-center transition-colors duration-(--motion-duration) ease-standard hover:bg-list-hover group-data-[state=open]:rounded-b-none",
          headerCornerClass,
        )}
      >
        <button
          type="button"
          data-shape="flush"
          aria-expanded={open}
          aria-controls={panelId}
          onClick={toggle}
          className={cn(
            "flex min-w-0 flex-1 cursor-default items-center gap-3 pl-4 text-left outline-none [--keyboard-focus-offset:-2px]",
            inset ? "min-h-11 py-2.5" : "min-h-14 py-3",
            action ? "pr-3 after:absolute after:inset-0 after:content-['']" : "pr-4",
            triggerCornerClass,
          )}
        >
          <span className="min-w-0 flex-1">
            <span className="flex flex-wrap items-center gap-2">
              <span
                className={cn(
                  inset ? "text-small-strong" : "text-large-strong",
                  "break-words text-primary",
                )}
              >
                {title}
              </span>
              {badge}
            </span>
            {summary ? (
              <span className="mt-0.5 block truncate text-small text-secondary">{summary}</span>
            ) : null}
          </span>
          {trailing ? <span className="inline-flex shrink-0 items-center">{trailing}</span> : null}
          {!action ? (
            <ChevronDown
              aria-hidden="true"
              className="size-4 shrink-0 text-tertiary transition-transform duration-(--motion-duration) ease-standard group-data-[state=open]:rotate-180 motion-reduce:transition-none"
            />
          ) : null}
        </button>
        {action ? (
          <>
            <div
              data-disclosure-action=""
              className="relative z-10 inline-flex shrink-0 items-center"
            >
              {action}
            </div>
            <ChevronDown
              aria-hidden="true"
              className="pointer-events-none mr-4 ml-3 size-4 shrink-0 text-tertiary transition-transform duration-(--motion-duration) ease-standard group-data-[state=open]:rotate-180 motion-reduce:transition-none"
            />
          </>
        ) : null}
      </div>
      <div
        id={panelId}
        hidden={!open}
        className={
          inset
            ? "relative before:pointer-events-none before:absolute before:inset-x-4 before:top-0 before:h-px before:bg-separator"
            : "border-t border-separator"
        }
      >
        {description ? (
          <div className="flex items-center gap-1.5 px-4 pt-3 text-small text-secondary">
            {description}
          </div>
        ) : null}
        {children}
      </div>
    </div>
  );
}

export const FieldLabel = Label;

// Isolates a render failure to one subtree, so a single bad node no longer
// escalates to the router boundary and replaces the whole screen. A changed
// resetKey means fresh content to try, so the boundary retries instead of
// staying stuck on the fallback.
type ErrorBoundaryProps = {
  fallback: React.ReactNode;
  resetKey?: unknown;
  children: React.ReactNode;
};
type ErrorBoundaryState = { failed: boolean; resetKey: unknown };
export class ErrorBoundary extends React.Component<ErrorBoundaryProps, ErrorBoundaryState> {
  state: ErrorBoundaryState = { failed: false, resetKey: this.props.resetKey };
  static getDerivedStateFromError(): Partial<ErrorBoundaryState> {
    return { failed: true };
  }
  static getDerivedStateFromProps(
    props: ErrorBoundaryProps,
    state: ErrorBoundaryState,
  ): Partial<ErrorBoundaryState> | null {
    return Object.is(props.resetKey, state.resetKey)
      ? null
      : { failed: false, resetKey: props.resetKey };
  }
  componentDidCatch(error: unknown) {
    reportRendererDiagnostic("react-caught", error, "subtree");
  }
  render() {
    return this.state.failed ? this.props.fallback : this.props.children;
  }
}

export function ErrorBoundaryView({ error, reset }: { error?: unknown; reset?: () => void }) {
  const [referenceId, setReferenceId] = React.useState<string | null>(null);
  React.useEffect(() => {
    setReferenceId(reportRendererDiagnostic("route-error", error, "router"));
  }, [error]);
  return (
    <div className="flex h-screen flex-col items-center justify-center gap-3 p-8 text-center">
      <Text variant="heading1">Something went wrong</Text>
      <Text color="secondary">
        Aiden Agent could not render this screen. Try again or open Diagnostics in Settings.
      </Text>
      {referenceId ? <Text color="secondary">Reference {referenceId}</Text> : null}
      {reset ? <Button onClick={reset}>Try again</Button> : null}
    </div>
  );
}

export { AidenIcon, type AidenIconProps } from "./aiden-icon";
