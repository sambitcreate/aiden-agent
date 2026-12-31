import * as React from "react";
import { Command as CommandPrimitive } from "cmdk";
import { Search } from "lucide-react";
import { cn } from "../lib/ui-utils";

export function Command({
  className,
  ref,
  ...props
}: React.ComponentPropsWithRef<typeof CommandPrimitive>) {
  return (
    <CommandPrimitive
      ref={ref}
      className={cn("flex w-full flex-col overflow-hidden bg-transparent text-primary", className)}
      {...props}
    />
  );
}

export function CommandInput({
  className,
  containerClassName,
  showSeparator = true,
  ref,
  ...props
}: React.ComponentPropsWithRef<typeof CommandPrimitive.Input> & {
  containerClassName?: string;
  showSeparator?: boolean;
}) {
  return (
    <div
      className={cn(
        "flex h-9 items-center gap-2 px-3",
        showSeparator && "border-b border-separator",
        containerClassName,
      )}
    >
      <Search className="size-4 shrink-0 text-tertiary" />
      <CommandPrimitive.Input
        ref={ref}
        className={cn(
          "h-full min-w-0 flex-1 bg-transparent text-regular outline-none placeholder:text-secondary",
          className,
        )}
        {...props}
      />
    </div>
  );
}

export function CommandList({
  className,
  ref,
  ...props
}: React.ComponentPropsWithRef<typeof CommandPrimitive.List>) {
  return (
    <CommandPrimitive.List
      ref={ref}
      className={cn(
        "h-[min(300px,calc(100vh-9rem))] max-h-[min(300px,calc(100vh-9rem))] overflow-y-auto p-1 outline-none",
        className,
      )}
      {...props}
    />
  );
}

export const CommandEmpty = ({
  className,
  ...props
}: React.ComponentPropsWithoutRef<typeof CommandPrimitive.Empty>) => (
  <CommandPrimitive.Empty
    className={cn("px-3 py-6 text-center text-small text-tertiary", className)}
    {...props}
  />
);

/** A labelled run of command items; the heading names the group for assistive tech. */
export function CommandGroup({
  className,
  ref,
  ...props
}: React.ComponentPropsWithRef<typeof CommandPrimitive.Group>) {
  return (
    <CommandPrimitive.Group
      ref={ref}
      className={cn(
        "[&_[cmdk-group-heading]]:px-2 [&_[cmdk-group-heading]]:pt-2 [&_[cmdk-group-heading]]:pb-1 [&_[cmdk-group-heading]]:text-small-strong [&_[cmdk-group-heading]]:text-tertiary",
        className,
      )}
      {...props}
    />
  );
}

export function CommandItem({
  className,
  ref,
  ...props
}: React.ComponentPropsWithRef<typeof CommandPrimitive.Item>) {
  return (
    <CommandPrimitive.Item
      ref={ref}
      className={cn(
        "relative flex cursor-default select-none items-center gap-2 rounded-lg px-2 py-1.5 text-regular outline-none transition-colors duration-(--motion-duration) ease-standard data-[selected=true]:bg-list-selection data-[disabled=true]:pointer-events-none data-[disabled=true]:opacity-45",
        className,
      )}
      {...props}
    />
  );
}

export const CommandSeparator = ({
  className,
  ...props
}: React.ComponentPropsWithoutRef<typeof CommandPrimitive.Separator>) => (
  <CommandPrimitive.Separator className={cn("my-1 h-px bg-separator", className)} {...props} />
);
