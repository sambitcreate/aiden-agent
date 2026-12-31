import { useEffect, useRef, useState } from "react";
import { LINKS } from "../content";
import { DownloadButton } from "./DownloadButton";

const navLinks = [
  { href: "/#features", label: "Features" },
  { href: LINKS.tour, label: "Take the tour" },
  { href: LINKS.bots, label: "Bots" },
  { href: LINKS.providers, label: "Models" },
  { href: LINKS.privacy, label: "Privacy" },
] as const;

type HeaderProps = {
  currentPath?: string;
};

export function Header({ currentPath }: HeaderProps) {
  const [menuOpen, setMenuOpen] = useState(false);
  const navRef = useRef<HTMLElement>(null);
  const toggleRef = useRef<HTMLButtonElement>(null);

  useEffect(() => {
    setMenuOpen(false);
  }, [currentPath]);

  useEffect(() => {
    if (!menuOpen) return undefined;

    const closeOnEscape = (event: KeyboardEvent) => {
      if (event.key === "Escape" && !event.defaultPrevented) {
        event.preventDefault();
        setMenuOpen(false);
        toggleRef.current?.focus();
      }
    };

    const closeOnOutsideClick = (event: PointerEvent) => {
      const target = event.target;
      if (target instanceof Node && !navRef.current?.contains(target)) {
        setMenuOpen(false);
      }
    };

    document.addEventListener("keydown", closeOnEscape);
    document.addEventListener("pointerdown", closeOnOutsideClick);
    return () => {
      document.removeEventListener("keydown", closeOnEscape);
      document.removeEventListener("pointerdown", closeOnOutsideClick);
    };
  }, [menuOpen]);

  return (
    <>
      <a className="skip-link" href="#main-content">
        Skip to main content
      </a>
      <header className="site-header">
        <nav className="site-nav" aria-label="Primary" ref={navRef}>
          <a className="brand" href="/">
            <img src="/assets/aiden-app-icon-192.png" alt="" width="28" height="28" />
            <span>Aiden</span>
          </a>
          <div className={menuOpen ? "nav-links open" : "nav-links"} id="primary-links">
            {navLinks.map((link) => {
              const isCurrent = Boolean(
                currentPath && !link.href.includes("#") && currentPath === link.href,
              );
              return (
                <a
                  key={link.href}
                  href={link.href}
                  aria-current={isCurrent ? "page" : undefined}
                  onClick={() => setMenuOpen(false)}
                >
                  {link.label}
                </a>
              );
            })}
          </div>
          <div className="nav-actions">
            <a className="pill pill-light nav-github" href={LINKS.agentRepo}>
              GitHub
            </a>
            <DownloadButton className="pill pill-dark" label="Download" />
            <button
              ref={toggleRef}
              className="menu-toggle"
              type="button"
              aria-expanded={menuOpen}
              aria-controls="primary-links"
              aria-label={menuOpen ? "Close navigation" : "Open navigation"}
              onClick={() => setMenuOpen((open) => !open)}
            >
              <span aria-hidden="true" />
              <span aria-hidden="true" />
            </button>
          </div>
        </nav>
      </header>
    </>
  );
}
