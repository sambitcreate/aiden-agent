import * as React from "react";
import type { ReactNode } from "react";

type PageTransitionProps = {
  children: ReactNode;
  routeKey: string;
};

const routeTransition = {
  "nav-forward": "nav-forward",
  default: "none",
} as const;

type ViewTransitionComponent = React.ComponentType<{
  children: ReactNode;
  default?: string;
  enter?: typeof routeTransition;
  exit?: typeof routeTransition;
}>;

const ViewTransition = (
  React as typeof React & {
    ViewTransition?: ViewTransitionComponent;
  }
).ViewTransition;

export function PageTransition({ children, routeKey }: PageTransitionProps) {
  if (!ViewTransition) {
    return <React.Fragment key={routeKey}>{children}</React.Fragment>;
  }

  return (
    <ViewTransition key={routeKey} default="none" enter={routeTransition} exit={routeTransition}>
      {children}
    </ViewTransition>
  );
}
