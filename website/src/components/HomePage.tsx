import { useEffect, useRef, useState } from "react";
import {
  bentoTiles,
  INSTALL_COMMAND,
  LINKS,
  providerLogos,
  providerStrip,
  setupSteps,
  trustPillars,
  type BentoTile,
} from "../content";
import { tourStops } from "../tour/script";
import { DownloadButton } from "./DownloadButton";
import { FAQSection } from "./FAQSection";
import { PhonePair } from "./PhonePair";
import { Screenshot } from "./Screenshot";

export function HomePage() {
  return (
    <div className="home">
      <section className="hero wrap" aria-labelledby="hero-title">
        <h1 id="hero-title">
          Aiden is an AI agent for your own computer.{" "}
          <span>It works in your folders, with any model, and asks before it acts.</span>
        </h1>
        <div className="hero-actions">
          <DownloadButton className="pill pill-dark pill-lg" />
          <a className="pill pill-light pill-lg" href={LINKS.tour}>
            Take the interactive tour{" "}
            <span className="pill-arrow" aria-hidden="true">
              →
            </span>
          </a>
        </div>
        <p className="hero-note">
          Free beta for Apple silicon Macs and <a href={LINKS.linuxGuide}>Linux on x64 and arm64</a>
          . Phone apps in private beta.
        </p>
      </section>

      <div className="wrap">
        <figure className="canvas canvas-hero">
          <Screenshot name="workspace" loading="eager" />
        </figure>
        <ul className="provider-strip" aria-label="Works with">
          {providerStrip.map((item) => (
            <li key={item.label}>
              <img src={providerLogos[item.logo].src} alt="" width="20" height="20" />
              {item.label}
              {"badge" in item ? <span className="badge">{item.badge}</span> : null}
            </li>
          ))}
        </ul>
      </div>

      <section className="section wrap" id="features" aria-labelledby="features-title">
        <h2 id="features-title">One agent for the work at your desk and the work you hand off.</h2>
        <p className="section-lede">
          Point Aiden at a folder and ask in plain words. Give the routine work to a Bot. Check in
          from your phone.
        </p>
        <div className="bento">
          {bentoTiles.map((tile) => (
            <BentoCard key={tile.id} tile={tile} />
          ))}
        </div>
      </section>

      <section className="tour-teaser wrap" aria-labelledby="tour-teaser-title">
        <div className="tour-teaser-inner tone-violet">
          <div>
            <p className="eyebrow">Interactive tour</p>
            <h2 id="tour-teaser-title">Spend a day with Aiden.</h2>
            <p>
              Click through a working copy of the app: accept a Bot's routine, approve a fix, follow
              a pull request and answer from your phone.
            </p>
            <a className="pill pill-dark pill-lg" href={LINKS.tour}>
              Start the tour{" "}
              <span className="pill-arrow" aria-hidden="true">
                →
              </span>
            </a>
          </div>
          <ol className="tour-teaser-times">
            {tourStops.map((stop) => (
              <li key={stop.id}>
                <span className="tour-teaser-time">{stop.time}</span>
                <span className="tour-teaser-text">
                  <b>{stop.title}</b>
                  <small>{stop.label}</small>
                </span>
              </li>
            ))}
          </ol>
        </div>
      </section>

      <section className="section wrap" aria-labelledby="steps-title">
        <h2 id="steps-title">Up and running in three steps.</h2>
        <ol className="steps">
          {setupSteps.map((step, index) => (
            <li key={step.title}>
              <span className="step-number" aria-hidden="true">
                {index + 1}
              </span>
              <h3>{step.title}</h3>
              <p>{step.body}</p>
            </li>
          ))}
        </ol>
      </section>

      <section className="section wrap" aria-labelledby="private-title">
        <h2 id="private-title">Private by default.</h2>
        <div className="pillars">
          {trustPillars.map((pillar) => (
            <article key={pillar.title}>
              <h3>{pillar.title}</h3>
              <p>{pillar.body}</p>
            </article>
          ))}
        </div>
      </section>

      <div className="wrap">
        <FAQSection />
      </div>

      <section className="wrap" id="download" aria-labelledby="download-title">
        <div className="canvas closing">
          <div className="closing-card">
            <h2 id="download-title">Free beta for Mac and Linux.</h2>
            <div className="hero-actions">
              <DownloadButton className="pill pill-dark pill-lg" />
              <a className="pill pill-light pill-lg" href={LINKS.releases}>
                Linux builds{" "}
                <span className="pill-arrow" aria-hidden="true">
                  →
                </span>
              </a>
            </div>
            <InstallCommandButton />
          </div>
        </div>
      </section>
    </div>
  );
}

function BentoCard({ tile }: { tile: BentoTile }) {
  return (
    <a
      className={`bento-tile bento-${tile.size}${tile.tone ? ` tone-${tile.tone}` : ""}`}
      href={tile.href}
      aria-labelledby={`tile-${tile.id}`}
    >
      <div className="bento-text">
        <span className="bento-kicker">{tile.kicker}</span>
        <h3 id={`tile-${tile.id}`}>{tile.title}</h3>
        <p>{tile.body}</p>
      </div>
      {tile.image ? (
        <div className={`bento-media media-${tile.id}`}>
          <Screenshot name={tile.image} />
        </div>
      ) : null}
      {tile.phones ? (
        <div className={`bento-media media-${tile.id}`}>
          <PhonePair />
        </div>
      ) : null}
      {tile.logos ? (
        <div className="bento-logos" aria-hidden="true">
          {tile.logos.map((logo) => (
            <span key={logo}>
              <img src={providerLogos[logo].src} alt="" width="40" height="40" />
            </span>
          ))}
        </div>
      ) : null}
    </a>
  );
}

function InstallCommandButton() {
  const [status, setStatus] = useState<"idle" | "copied" | "failed">("idle");
  const timerRef = useRef<number | null>(null);

  useEffect(() => {
    return () => {
      if (timerRef.current !== null) window.clearTimeout(timerRef.current);
    };
  }, []);

  const handleCopy = () => {
    const scheduleReset = () => {
      if (timerRef.current !== null) window.clearTimeout(timerRef.current);
      timerRef.current = window.setTimeout(() => setStatus("idle"), 1800);
    };

    const writeText = navigator.clipboard?.writeText;
    if (!writeText) {
      setStatus("failed");
      scheduleReset();
      return;
    }

    Promise.resolve(writeText.call(navigator.clipboard, INSTALL_COMMAND))
      .then(() => {
        setStatus("copied");
        scheduleReset();
      })
      .catch(() => {
        setStatus("failed");
        scheduleReset();
      });
  };

  return (
    <div className="install-command">
      <code>{INSTALL_COMMAND}</code>
      <button
        type="button"
        className={status === "copied" ? "install-copy-badge is-copied" : "install-copy-badge"}
        onClick={handleCopy}
        aria-label={`Copy install command: ${INSTALL_COMMAND}`}
      >
        {status === "copied" ? "Copied" : status === "failed" ? "Unable to copy" : "Copy"}
      </button>
      <span className="sr-only" role="status">
        {status === "copied"
          ? "Install command copied to clipboard."
          : status === "failed"
            ? "Could not copy install command."
            : ""}
      </span>
    </div>
  );
}
