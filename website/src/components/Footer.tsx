import { LINKS } from "../content";

export function Footer() {
  return (
    <footer className="site-footer">
      <div className="site-footer-inner">
        <span>
          © 2026 Aiden · Made in New York by{" "}
          <a href={LINKS.creator} target="_blank" rel="noopener noreferrer">
            Sambit Biswas
          </a>
        </span>
        <nav aria-label="Footer">
          <a href={LINKS.tour}>Tour</a>
          <a href={LINKS.providers}>Models</a>
          <a href={LINKS.privacy}>Privacy</a>
          <a href={LINKS.terms}>Terms</a>
          <a href={LINKS.support}>Support</a>
          <a href={LINKS.agentRepo}>GitHub</a>
        </nav>
      </div>
    </footer>
  );
}
