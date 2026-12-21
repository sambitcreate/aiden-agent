import {
  LINKS,
  providerLogos,
  subpages,
  type ProviderLogoGroup,
  type SubpagePath,
} from "../content";
import { DownloadButton } from "./DownloadButton";
import { Screenshot } from "./Screenshot";

type ProductPageProps = {
  page: SubpagePath;
};

const backgroundImage: Record<string, string> = {
  "bg-2": "/assets/aiden-page-bg-2.jpg",
  "bg-3": "/assets/aiden-page-bg-3.jpg",
  "bg-4": "/assets/aiden-page-bg-4.jpg",
  "bg-5": "/assets/aiden-page-bg-5.jpg",
};

function ProviderLogoGroups({ groups }: { groups: readonly ProviderLogoGroup[] }) {
  return (
    <section className="logo-groups" aria-label="Supported providers">
      {groups.map((group) => (
        <article key={group.title}>
          <h2>{group.title}</h2>
          <ul>
            {group.logos.map((logoKey) => {
              const logo = providerLogos[logoKey];

              return (
                <li key={logo.name}>
                  <img
                    src={logo.src}
                    alt=""
                    loading="lazy"
                    decoding="async"
                    width="20"
                    height="20"
                  />
                  <span>{logo.name}</span>
                </li>
              );
            })}
          </ul>
        </article>
      ))}
    </section>
  );
}

export function ProductPage({ page }: ProductPageProps) {
  const content = subpages[page];
  const logoGroups = "logoGroups" in content ? content.logoGroups : undefined;

  return (
    <article className="product-page wrap">
      <header className="product-hero">
        <p className="eyebrow">{content.eyebrow}</p>
        <h1>{content.title}</h1>
        <p className="product-summary">{content.summary}</p>
        <div className="hero-actions">
          <DownloadButton className="pill pill-dark pill-lg" />
          <a className="pill pill-light pill-lg" href={LINKS.tour}>
            Take the interactive tour{" "}
            <span className="pill-arrow" aria-hidden="true">
              →
            </span>
          </a>
        </div>
      </header>

      <figure
        className="canvas canvas-product"
        style={{ backgroundImage: `url(${backgroundImage[content.background]})` }}
      >
        <Screenshot name={content.image} loading="eager" />
      </figure>

      <section className="product-details" aria-label={`${content.eyebrow} details`}>
        <div className="product-primary">
          <h2>How it works in Aiden</h2>
          <p>{content.primary}</p>
          <ul className="chips" aria-label="Highlights">
            {content.proof.map((item) => (
              <li key={item}>{item}</li>
            ))}
          </ul>
        </div>
        <ul className="detail-grid">
          {content.bullets.map((bullet) => (
            <li key={bullet}>{bullet}</li>
          ))}
        </ul>
      </section>

      {logoGroups ? <ProviderLogoGroups groups={logoGroups} /> : null}
    </article>
  );
}
