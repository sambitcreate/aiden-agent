import { LINKS } from "../content";

type DownloadButtonProps = {
  className?: string;
  id?: string;
  label?: string;
};

export function DownloadButton({ className, id, label = "Download for Mac" }: DownloadButtonProps) {
  return (
    <a
      id={id}
      className={["download-button", className].filter(Boolean).join(" ")}
      href={LINKS.agentBetaDownload}
      download
      aria-label="Download Aiden for Apple silicon Macs"
    >
      <svg className="apple-icon" viewBox="0 0 24 24" aria-hidden="true" focusable="false">
        <path
          fill="currentColor"
          d="M16.4 12.6c0-2.6 2.1-3.8 2.2-3.9-1.2-1.8-3.1-2-3.7-2-1.6-.2-3.1.9-3.9.9s-2-.9-3.4-.9c-1.7 0-3.3 1-4.2 2.6-1.8 3.1-.5 7.7 1.3 10.2.8 1.2 1.8 2.6 3.1 2.6 1.3-.1 1.7-.8 3.3-.8 1.5 0 1.9.8 3.3.8 1.4 0 2.2-1.3 3-2.5.9-1.4 1.3-2.7 1.3-2.8 0 0-2.6-1-2.6-4.2zM13.9 5c.7-.8 1.2-2 1-3.1-1 0-2.2.7-2.9 1.5-.6.7-1.2 1.9-1 3 1.1.1 2.2-.6 2.9-1.4z"
        />
      </svg>
      <span className="label">{label}</span>
    </a>
  );
}
