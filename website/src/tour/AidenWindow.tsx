import { useEffect, useRef, useState, type CSSProperties, type ReactNode } from "react";
import { Icon, type IconName } from "./icons";
import { usePresence } from "./motion";
import type { TourStopId } from "./script";

export type SidebarTarget = "chief" | "researcher" | "pricing" | "settings" | "release";

const targetStop: Record<SidebarTarget, TourStopId> = {
  chief: "morning",
  pricing: "fix",
  settings: "helpers",
  release: "limit",
  researcher: "phone",
};

type AidenWindowProps = {
  active: SidebarTarget;
  title: string;
  workspace?: string;
  sceneKey: string;
  direction?: 1 | -1;
  onNavigate: (stop: TourStopId) => void;
  children: ReactNode;
  composer: ReactNode;
  panel?: ReactNode;
  dimmed?: boolean;
  resumed?: boolean;
  disabled?: boolean;
};

export function AidenWindow({
  active,
  title,
  workspace,
  sceneKey,
  direction = 1,
  onNavigate,
  children,
  composer,
  panel,
  dimmed,
  resumed,
  disabled,
}: AidenWindowProps) {
  const hasPanel = Boolean(panel);
  const panelPresence = usePresence(hasPanel, 240);
  const latestPanelRef = useRef<ReactNode>(panel);
  const [exitingPanel, setExitingPanel] = useState<ReactNode>(null);

  useEffect(() => {
    if (panel) {
      latestPanelRef.current = panel;
    }
  });

  useEffect(() => {
    if (hasPanel) {
      setExitingPanel(null);
    } else if (panelPresence.mounted) {
      setExitingPanel(latestPanelRef.current);
    } else {
      setExitingPanel(null);
      latestPanelRef.current = null;
    }
  }, [hasPanel, panelPresence.mounted]);

  const renderedPanel = panelPresence.mounted ? (panel ?? exitingPanel) : null;

  const className = ["aw", dimmed ? "aw-dimmed" : "", resumed ? "aw-resumed" : ""]
    .filter(Boolean)
    .join(" ");

  return (
    <div className={className} inert={dimmed || disabled ? true : undefined}>
      <aside className="aw-sidebar" aria-label="Aiden sidebar">
        <div className="aw-titlebar">
          <span className="aw-lights" aria-hidden="true">
            <i />
            <i />
            <i />
          </span>
          <span className="aw-titlebar-icons" aria-hidden="true">
            <Icon name="sidebar" size={15} />
            <Icon name="back" size={15} />
            <Icon name="forward" size={15} />
          </span>
        </div>
        <div className="aw-search" aria-hidden="true">
          <Icon name="search" size={13} />
          Search chats…
        </div>
        <StaticRow icon="compose" label="New Agent" />
        <StaticRow icon="clock" label="Scheduled" />
        <StaticRow icon="bot" label="Bots" />

        <div className="aw-group">
          <span>Workspaces</span>
          <Icon name="plus" size={13} />
        </div>
        <div className="aw-folder">
          <Icon name="chevronDown" size={12} />
          <Icon name="folder" size={14} />
          aiden-website
        </div>
        <NavRow
          target="pricing"
          label="Speed up the pricing page"
          active={active}
          onNavigate={onNavigate}
        />
        <NavRow
          target="settings"
          label="Settings feels slow"
          active={active}
          onNavigate={onNavigate}
        />
        <NavRow
          target="release"
          label="Release notes for 0.63"
          active={active}
          onNavigate={onNavigate}
        />
        <div className="aw-row aw-chat aw-static">Tighten the onboarding copy</div>

        <div className="aw-group">
          <span>Bots</span>
        </div>
        <NavRow
          target="chief"
          label="Chief of Staff"
          avatar="cos"
          active={active}
          onNavigate={onNavigate}
        />
        <NavRow
          target="researcher"
          label="Researcher"
          avatar="res"
          active={active}
          onNavigate={onNavigate}
        />

        <div className="aw-sidebar-foot">
          <StaticRow icon="user" label="Profile" />
          <StaticRow icon="gear" label="Settings" />
        </div>
      </aside>

      <section className="aw-main" aria-label={`${title} chat`}>
        <header className="aw-header">
          <div className="aw-header-meta" key={active}>
            <strong>{title}</strong>
            {workspace ? (
              <span className="aw-chip">
                <Icon name="folder" size={12} />
                {workspace}
              </span>
            ) : null}
          </div>
          <span className="aw-header-icons" aria-hidden="true">
            <Icon name="terminal" size={15} />
            <Icon name="branch" size={15} />
            <Icon name="dots" size={15} />
          </span>
        </header>
        <div className={hasPanel ? "aw-body has-panel" : "aw-body"}>
          <ChatThread sceneKey={sceneKey} direction={direction}>
            {children}
          </ChatThread>
          <div
            className="aw-panel-slot"
            data-state={panelPresence.state}
            inert={panelPresence.state === "exiting" ? true : undefined}
          >
            {renderedPanel}
          </div>
        </div>
        <div className="aw-composer-wrap">{composer}</div>
      </section>
    </div>
  );
}

function StaticRow({ icon, label }: { icon: IconName; label: string }) {
  return (
    <div className="aw-row aw-static">
      <Icon name={icon} size={14} />
      {label}
    </div>
  );
}

function NavRow({
  target,
  label,
  avatar,
  active,
  onNavigate,
}: {
  target: SidebarTarget;
  label: string;
  avatar?: "cos" | "res";
  active: SidebarTarget;
  onNavigate: (stop: TourStopId) => void;
}) {
  const current = active === target;
  return (
    <button
      type="button"
      className={avatar ? "aw-row aw-bot" : "aw-row aw-chat"}
      aria-current={current ? "page" : undefined}
      onClick={() => onNavigate(targetStop[target])}
    >
      {avatar ? <BotAvatar kind={avatar} /> : null}
      <span>{label}</span>
    </button>
  );
}

export function BotAvatar({ kind, size = 18 }: { kind: "cos" | "res"; size?: number }) {
  return (
    <span
      className={`aw-avatar aw-avatar-${kind}`}
      style={{ width: size, height: size }}
      aria-hidden="true"
    >
      <i />
      <i />
    </span>
  );
}

type ComposerProps = {
  text?: string;
  placeholder?: string;
  model: string;
  access?: string;
  chips?: ReactNode;
  sendReady?: boolean;
  onSend?: () => void;
};

export function Composer({
  text,
  placeholder = "Ask Aiden anything",
  model,
  access,
  chips,
  sendReady,
  onSend,
}: ComposerProps) {
  return (
    <div className="aw-composer">
      {chips ? <div className="aw-composer-chips">{chips}</div> : null}
      <div className={text ? "aw-input" : "aw-input aw-placeholder"} aria-live="off">
        {text || placeholder}
        {text && !sendReady ? <span className="aw-caret" aria-hidden="true" /> : null}
      </div>
      <div className="aw-composer-row">
        <span className="aw-icon-btn" aria-hidden="true">
          <Icon name="plus" size={15} />
        </span>
        {access ? (
          <span className="aw-pill">
            <Icon name="shield" size={12} />
            {access}
          </span>
        ) : null}
        <span className="aw-pill">{model}</span>
        <span className="aw-spacer" />
        <span className="aw-icon-btn" aria-hidden="true">
          <Icon name="mic" size={15} />
        </span>
        <button
          type="button"
          className={sendReady ? "aw-send aw-send-ready tour-hint" : "aw-send"}
          disabled={!sendReady}
          onClick={onSend}
          aria-label="Send message"
        >
          <Icon name="arrowUp" size={15} />
        </button>
      </div>
    </div>
  );
}

export function UserBubble({ children }: { children: ReactNode }) {
  return <div className="aw-user">{children}</div>;
}

export function Activity({
  icon,
  children,
  busy,
}: {
  icon: IconName;
  children: ReactNode;
  busy?: boolean;
}) {
  return (
    <div className={busy ? "aw-activity aw-busy" : "aw-activity"}>
      <Icon name={icon} size={13} />
      <span>{children}</span>
    </div>
  );
}

export function Thinking({ state = "open" }: { state?: "open" | "exiting" }) {
  return (
    <div className="aw-thinking" data-state={state} aria-label="Thinking">
      <i />
      <i />
      <i />
    </div>
  );
}

/** Scrolls with the chat as it grows, like the app does, unless the visitor has scrolled up to read. */
function ChatThread({
  children,
  sceneKey,
  direction,
}: {
  children: ReactNode;
  sceneKey: string;
  direction: 1 | -1;
}) {
  const threadRef = useRef<HTMLDivElement>(null);
  const innerRef = useRef<HTMLDivElement>(null);

  useEffect(() => {
    const thread = threadRef.current;
    const inner = innerRef.current;
    if (!thread) return undefined;
    thread.scrollTop = 0;

    if (!inner || typeof ResizeObserver === "undefined") return undefined;
    let pinned = true;
    const onScroll = () => {
      if (thread.scrollHeight - thread.scrollTop - thread.clientHeight < 24) pinned = true;
    };
    const onWheel = (event: WheelEvent) => {
      if (event.deltaY < 0) pinned = false;
    };
    const onTouch = () => {
      pinned = false;
    };
    const observer = new ResizeObserver(() => {
      if (pinned) thread.scrollTop = thread.scrollHeight;
    });
    thread.addEventListener("scroll", onScroll, { passive: true });
    thread.addEventListener("wheel", onWheel, { passive: true });
    thread.addEventListener("touchmove", onTouch, { passive: true });
    observer.observe(inner);
    return () => {
      thread.removeEventListener("scroll", onScroll);
      thread.removeEventListener("wheel", onWheel);
      thread.removeEventListener("touchmove", onTouch);
      observer.disconnect();
    };
  }, [sceneKey]);

  return (
    <div className="aw-thread" ref={threadRef}>
      <div
        key={sceneKey}
        className="aw-thread-inner"
        ref={innerRef}
        style={{ "--dir": direction } as CSSProperties}
      >
        {children}
      </div>
    </div>
  );
}
