import { Image as ImageIcon, Layers, Play, Sparkles, Type } from "lucide-react";
import { ArtButton, ArtChip, ArtIcon, ArtWindow, Bar, type ArtProps } from "./art-kit";

/**
 * Create Images node workflow canvas: a Prompt node wired into a Generate node
 * with multi-variant output tiles and a Run action. Code-drawn using only the
 * shared art kit, theme tokens, and `oa-anim-*` classes so Reduce Motion keeps
 * a clean still pose.
 */
export function CreateImagesArt(_props: ArtProps) {
  return (
    <ArtWindow style={{ left: 6, top: 6, width: 184, height: 84, padding: 6 }}>
      <svg
        aria-hidden="true"
        viewBox="0 0 184 84"
        style={{
          position: "absolute",
          inset: 0,
          width: "100%",
          height: "100%",
          pointerEvents: "none",
        }}
      >
        <path
          d="M 74 36 C 84 36, 86 40, 96 40"
          fill="none"
          stroke="var(--oa-bar)"
          strokeWidth="1.5"
          strokeLinecap="round"
        />
        <circle cx="74" cy="36" r="2.2" fill="var(--oa-ink)" />
        <circle cx="96" cy="40" r="2.2" fill="var(--oa-ink)" />
      </svg>

      <div
        role="group"
        aria-label="Prompt node"
        style={{
          position: "absolute",
          left: 8,
          top: 14,
          width: 66,
          padding: 5,
          borderRadius: 8,
          background: "var(--surface-popover)",
          boxShadow: "var(--elevation-control)",
          display: "flex",
          flexDirection: "column",
          gap: 4,
        }}
      >
        <div className="oa-row" style={{ gap: 3 }}>
          <ArtIcon icon={Type} />
          <span className="oa-strong">Prompt</span>
        </div>
        <Bar width="92%" tone="ink" className="oa-anim-type" />
        <Bar width="70%" tone="soft" className="oa-anim-type" style={{ animationDelay: "0.35s" }} />
      </div>

      <div
        role="group"
        aria-label="Generate node"
        style={{
          position: "absolute",
          left: 96,
          top: 8,
          width: 80,
          padding: 5,
          borderRadius: 8,
          background: "var(--surface-popover)",
          boxShadow: "var(--elevation-popover)",
          display: "flex",
          flexDirection: "column",
          gap: 4,
        }}
      >
        <div className="oa-row" style={{ gap: 3 }}>
          <ArtIcon icon={Sparkles} />
          <span className="oa-strong">Generate</span>
        </div>
        <div
          role="list"
          aria-label="Generated previews"
          style={{
            display: "grid",
            gridTemplateColumns: "repeat(2, 1fr)",
            gap: 3,
          }}
        >
          <div
            role="listitem"
            className="oa-anim-pop"
            style={{
              height: 22,
              borderRadius: 4,
              background: "var(--oa-fill)",
              display: "grid",
              placeItems: "center",
              animationDelay: "0.4s",
            }}
          >
            <ArtIcon icon={ImageIcon} />
          </div>
          <div
            role="listitem"
            className="oa-anim-pop"
            style={{
              height: 22,
              borderRadius: 4,
              background: "color-mix(in srgb, var(--oa-tint) 38%, var(--surface-popover))",
              display: "grid",
              placeItems: "center",
              animationDelay: "0.75s",
            }}
          >
            <ArtIcon icon={ImageIcon} />
          </div>
        </div>
        <div className="oa-row" style={{ gap: 3 }}>
          <ArtChip icon={Layers}>2</ArtChip>
          <span className="oa-grow" />
          <ArtButton
            variant="primary"
            icon={Play}
            className="oa-anim-press"
            style={{ height: 14, padding: "0 5px", animationDelay: "1.1s" }}
          >
            Run
          </ArtButton>
        </div>
      </div>
    </ArtWindow>
  );
}
