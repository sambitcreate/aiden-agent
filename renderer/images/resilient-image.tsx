import { ImageOff } from "lucide-react";
import * as React from "react";
import { cn } from "../lib/ui-utils";

export interface ResilientImageProps extends Omit<
  React.ImgHTMLAttributes<HTMLImageElement>,
  "src"
> {
  src: string;
  fallbackClassName?: string;
  iconClassName?: string;
}

/**
 * Renders an `<img>` and falls back to a quiet semantic placeholder (`bg-well text-tertiary`
 * + `ImageOff`) if the image fails to load, resetting automatically when `src` changes.
 */
export function ResilientImage({
  src,
  alt = "",
  className,
  fallbackClassName,
  iconClassName,
  style,
  onError,
  ...props
}: ResilientImageProps) {
  const [failedSrc, setFailedSrc] = React.useState<string | null>(null);
  if (failedSrc === src) {
    return (
      <span
        style={style}
        className={cn(
          "image-broken-placeholder grid size-full aspect-square place-items-center rounded-control bg-well text-tertiary",
          fallbackClassName,
        )}
        role={alt ? "img" : undefined}
        aria-label={alt || undefined}
        aria-hidden={alt ? undefined : true}
        data-image-broken=""
      >
        <ImageOff aria-hidden="true" className={cn("size-4", iconClassName)} />
      </span>
    );
  }
  return (
    <img
      {...props}
      src={src}
      alt={alt}
      style={style}
      className={className}
      onError={(event) => {
        setFailedSrc(src);
        onError?.(event);
      }}
    />
  );
}
