import * as React from "react";
import { Toaster as SonnerToaster, toast } from "sonner";

export { toast };

export function Toaster(props: React.ComponentProps<typeof SonnerToaster>) {
  return <SonnerToaster position="top-center" offset={52} richColors {...props} />;
}
