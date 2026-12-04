import { Button } from "./Button";

export const meta = {
  title: "Button",
  width: 260,
  height: 140,
};

export function Primary() {
  return <Button variant="primary">Don't click</Button>;
}

export function Secondary() {
  return <Button variant="secondary">Secondary action</Button>;
}

export function Danger() {
  return <Button variant="danger">Delete item</Button>;
}

export function Ghost() {
  return <Button variant="ghost">Ghost button</Button>;
}

export function Disabled() {
  return (
    <Button variant="primary" disabled>
      Disabled
    </Button>
  );
}

export function Loading() {
  return (
    <Button variant="primary" loading>
      Save
    </Button>
  );
}

export function Large() {
  return (
    <Button variant="primary" size="lg">
      Large CTA
    </Button>
  );
}

export function ExtraSmall() {
  return (
    <Button variant="secondary" size="xs">
      XS
    </Button>
  );
}
