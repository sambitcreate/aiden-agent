import React from "react";

function resolveImageSrc(src) {
  if (typeof src === "string") return src;
  if (src && typeof src === "object") {
    if (typeof src.src === "string") return src.src;
    if (src.default && typeof src.default === "object" && typeof src.default.src === "string") {
      return src.default.src;
    }
  }
  return "";
}

function resolveImageDim(propVal, src, key) {
  if (propVal !== undefined) return propVal;
  if (src && typeof src === "object") {
    if (typeof src[key] === "number" || typeof src[key] === "string") return src[key];
    if (
      src.default &&
      typeof src.default === "object" &&
      (typeof src.default[key] === "number" || typeof src.default[key] === "string")
    ) {
      return src.default[key];
    }
  }
  return undefined;
}

const IMAGE_OMIT_PROPS = [
  "loader",
  "quality",
  "placeholder",
  "blurDataURL",
  "unoptimized",
  "onLoadingComplete",
];

export default React.forwardRef(function NextImage(
  { src, alt = "", width, height, fill, priority, loading, overrideSrc, sizes, style, ...rest },
  ref,
) {
  const domProps = { ...rest };
  for (const key of IMAGE_OMIT_PROPS) delete domProps[key];
  const resolvedSrc =
    typeof overrideSrc === "string" && overrideSrc ? overrideSrc : resolveImageSrc(src);
  const resolvedWidth = fill ? undefined : resolveImageDim(width, src, "width");
  const resolvedHeight = fill ? undefined : resolveImageDim(height, src, "height");
  const resolvedStyle = fill
    ? { position: "absolute", height: "100%", width: "100%", inset: 0, ...style }
    : style;

  return React.createElement("img", {
    ...domProps,
    ref,
    src: resolvedSrc,
    alt,
    width: resolvedWidth,
    height: resolvedHeight,
    sizes,
    loading: priority ? "eager" : loading,
    style: resolvedStyle,
  });
});

export function getImageProps(props) {
  const { src, alt = "", width, height, fill, priority, loading, sizes, style } = props || {};
  const resolvedSrc = resolveImageSrc(src);
  const resolvedWidth = fill ? undefined : resolveImageDim(width, src, "width");
  const resolvedHeight = fill ? undefined : resolveImageDim(height, src, "height");
  return {
    props: {
      src: resolvedSrc,
      alt,
      width: resolvedWidth,
      height: resolvedHeight,
      sizes,
      loading: priority ? "eager" : loading,
      style: fill
        ? { position: "absolute", height: "100%", width: "100%", inset: 0, ...style }
        : style,
    },
  };
}
