import * as React from "react";
import {
  settingsTabFor,
  settingsTabLabel,
  type SettingsPageEntry,
  type SettingsSection,
} from "../../lib/settings-section";
import { Text } from "../ui";
import { Tabs, tabIds } from "../ui-primitives";
import { cn } from "../../lib/ui-utils";

/** The spot on the page to scroll into view, such as `links` on Appearance or `botBubbles` on Bots. A new `request` scrolls again. */
export const SettingsAnchorContext = React.createContext<{
  section: SettingsSection;
  request: number;
} | null>(null);

/** Changes each time the person opens the section, choosing it again in the sidebar included. A page with its own subpage returns to its overview. */
export const SettingsOpenContext = React.createContext<number>(0);

/** Shared Settings page hierarchy. FieldSet and Field supply its grouped cards and rows. */
export function SettingsPage({
  title,
  description,
  descriptionId,
  heading = true,
  headingRef,
  children,
}: React.PropsWithChildren<{
  title: string;
  description: string;
  descriptionId?: string;
  heading?: boolean;
  headingRef?: React.Ref<HTMLHeadingElement>;
}>) {
  return (
    <div className="settings-page">
      {heading ? (
        <SettingsPageHeading
          title={title}
          description={description}
          descriptionId={descriptionId}
          headingRef={headingRef}
        />
      ) : null}
      {children}
    </div>
  );
}

/** Shared heading layout for settings destinations, with an optional hint, leading slot, details, or trailing actions. */
export function SettingsPageHeading({
  as: Wrapper = "div",
  title,
  description,
  descriptionId,
  descriptionAs = "p",
  descriptionClassName,
  hint,
  hintContainerAs: HintContainer = "span",
  hintGap = "gap-1.5",
  actions,
  leading,
  titleClassName,
  headingId,
  headingRef,
  children,
}: {
  as?: "header" | "div";
  title: string;
  titleClassName?: string;
  /** Gives the heading an id and lets the page move focus to it, e.g. after its subpage closes. */
  headingId?: string;
  /** Ref for moving focus to the heading programmatically, e.g. on subpages. */
  headingRef?: React.Ref<HTMLHeadingElement>;
  description: React.ReactNode;
  descriptionId?: string;
  descriptionAs?: "p" | "span";
  descriptionClassName?: string;
  hint?: React.ReactNode;
  hintContainerAs?: "span" | "div";
  hintGap?: "gap-1" | "gap-1.5";
  actions?: React.ReactNode;
  leading?: React.ReactNode;
  children?: React.ReactNode;
}) {
  const focusableHeading = Boolean(headingId || headingRef);
  const heading = (
    <Text
      as="h1"
      variant="heading1"
      ref={headingRef as React.Ref<HTMLElement> | undefined}
      {...(headingId ? { id: headingId } : {})}
      {...(focusableHeading ? { tabIndex: -1 } : {})}
      className={cn("block", focusableHeading && "outline-none", titleClassName)}
    >
      {title}
    </Text>
  );
  return (
    <Wrapper
      className={cn(
        "settings-page-heading flex items-start justify-between gap-4",
        leading && "items-center",
      )}
    >
      {leading}
      <div className="min-w-0 flex-1">
        {hint ? (
          <HintContainer className={`flex items-center ${hintGap}`}>
            {heading}
            {hint}
          </HintContainer>
        ) : (
          heading
        )}
        <Text
          id={descriptionId}
          as={descriptionAs}
          variant="small"
          color="secondary"
          className={cn("mt-0.5 block", descriptionClassName)}
        >
          {description}
        </Text>
        {children}
      </div>
      {actions}
    </Wrapper>
  );
}

/** A merged page's tab strip and selected panel. A page with one tab renders only its content. */
export function SettingsPageTabs({
  page,
  section,
  onSelect,
  children,
}: React.PropsWithChildren<{
  page: SettingsPageEntry;
  section: SettingsSection;
  onSelect: (section: SettingsSection) => void;
}>) {
  const idBase = React.useId();
  if (page.tabs.length < 2) return children;
  // An anchor (Bot bubbles on Bots) shows the tab that holds it.
  const tab = settingsTabFor(page, section);
  const ids = tabIds(idBase, tab);
  return (
    <>
      <Tabs
        className="mb-7"
        aria-label={page.title}
        idBase={idBase}
        value={tab}
        onValueChange={onSelect}
        items={page.tabs.map((tab) => ({ value: tab, label: settingsTabLabel(tab) }))}
      />
      <div role="tabpanel" id={ids.panel} aria-labelledby={ids.tab}>
        {children}
      </div>
    </>
  );
}
