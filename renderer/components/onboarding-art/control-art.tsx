import {
  AlarmClock,
  Bot,
  CalendarClock,
  Check,
  ChevronRight,
  Cpu,
  Ellipsis,
  Folder,
  Keyboard,
  Link2,
  Lock,
  MessageSquare,
  Mic,
  Monitor,
  Moon,
  MousePointerClick,
  OctagonAlert,
  PanelRightOpen,
  PictureInPicture2,
  Play,
  Repeat,
  Search,
  Send,
  Settings,
  ShieldCheck,
  ShieldQuestion,
  Sun,
  Wrench,
  X,
  type LucideIcon,
} from "lucide-react";
import { AidenActivityMark } from "../aiden-activity-mark";
import { AvatarFace } from "../bot-avatar";
import { ProviderIcon } from "../provider-icon";
import { useAppCapabilities } from "../../lib/app-capabilities";
import { THEME_PRESETS, type ThemePresetId } from "../../shared/appearance";
import { thisComputerLabel } from "../../shared/computer-noun";
import {
  COMMAND_BY_ID,
  prettyAcceleratorForPlatform,
  type CommandId,
} from "../../shared/keybindings";
import {
  ArtButton,
  ArtChip,
  ArtComposer,
  ArtIcon,
  ArtWindow,
  Bar,
  Radio,
  Toggle,
  TrafficLights,
  type ArtProps,
} from "./art-kit";

/* Art for the "Automate and stay in control" tiles. */

/** The composer's approvals menu, in its real order and icon colours. */
const ACCESS_LEVELS = [
  { label: "Auto", icon: ShieldCheck, color: "var(--text-secondary)", detail: "60%" },
  { label: "Ask", icon: ShieldQuestion, color: "var(--text-secondary)", detail: "84%" },
  { label: "Never ask", icon: OctagonAlert, color: "var(--support-warning)", detail: "70%" },
] as const;

export function PermissionsArt() {
  return (
    <>
      <div
        className="oa-stack"
        style={{ position: "absolute", left: 12, top: 12, gap: 5, justifyItems: "start" }}
      >
        <ArtChip icon={Folder}>
          <span className="oa-mono">aiden-macos</span>
        </ArtChip>
        <ArtChip icon={Lock}>Keys encrypted</ArtChip>
      </div>
      <ArtWindow raised className="oa-perm-menu" style={{ left: 132, top: 9, width: 172 }}>
        <div className="oa-perm-selection">
          <Radio checked />
        </div>
        {ACCESS_LEVELS.map(({ label, icon, color, detail }) => (
          <div key={label} className="oa-perm-row">
            <Radio />
            <span style={{ color, display: "contents" }}>
              <ArtIcon icon={icon} />
            </span>
            <span className="oa-perm-label">
              <b>{label}</b>
              <Bar width={detail} tone="soft" />
            </span>
          </div>
        ))}
      </ArtWindow>
    </>
  );
}

// Five offset sine strands, like the ribbon Live draws while it speaks.
const RIBBON_STRANDS = [0, 1, 2, 3, 4].map((strand) => {
  const phase = strand * 0.9;
  const amplitude = 5 + strand * 1.2;
  let d = "";
  for (let x = 0; x <= 96; x += 4) {
    const edge = Math.sin((Math.PI * x) / 96);
    const y = 12 + Math.sin(x / 9 + phase) * amplitude * edge;
    d += `${x === 0 ? "M" : "L"}${x} ${y.toFixed(1)} `;
  }
  return d.trim();
});

/** Live's ribbon pill floating above a chat's composer, with its captions card, while Live speaks. */
export function AidenLiveArt() {
  return (
    <>
      <ArtWindow className="oa-live-chat" style={{ left: 14, top: 12, width: 364, height: 196 }}>
        <div className="oa-live-chat-bar oa-separator-bottom">
          <TrafficLights />
          <Bar width={58} tone="soft" />
        </div>
        <div className="oa-live-chat-body">
          <span className="oa-live-bubble">
            <Bar width={96} tone="soft" />
          </span>
          <div className="oa-stack" style={{ gap: 5, width: "72%" }}>
            <Bar width="92%" />
            <Bar width="70%" tone="soft" />
          </div>
        </div>
      </ArtWindow>
      <ArtComposer style={{ left: 56, top: 148, width: 280 }} placeholder="Ask anything" />
      <div className="oa-live-captions oa-anim-pop" style={{ left: 98, top: 48, width: 196 }}>
        <div className="oa-row">
          <b>You</b>
          <Bar width="58%" tone="soft" />
        </div>
        <div className="oa-row">
          <b>Aiden</b>
          <Bar width="74%" tone="soft" />
        </div>
      </div>
      {/* The floating ribbon pill, dark glass in every theme, as in the app. */}
      <div className="oa-live-pill" style={{ left: 70, top: 98, width: 252 }}>
        <span className="oa-live-ribbon">
          {RIBBON_STRANDS.map((strand, index) => (
            <span
              key={strand}
              className="oa-live-strand oa-anim-bars"
              style={{
                color: `var(--live-spectrum-${index + 1})`,
                transformOrigin: "center",
                animationDelay: `${index * 0.18}s`,
                opacity: 0.55 + index * 0.08,
              }}
            >
              <svg viewBox="0 0 96 24" preserveAspectRatio="none">
                <path d={strand} />
              </svg>
            </span>
          ))}
        </span>
        <span className="oa-live-pill-title">Speaking</span>
        <span className="oa-grow" />
        <span className="oa-live-pill-control">
          <ArtIcon icon={Mic} />
        </span>
        <span className="oa-live-pill-control">
          <ArtIcon icon={Ellipsis} />
        </span>
        <span className="oa-live-pill-control oa-live-pill-end">
          <ArtIcon icon={X} />
        </span>
      </div>
    </>
  );
}

/**
 * The first Bot's chat (plan §4.1): Chief asks what it should help with and
 * offers replies, the person answers, and Chief sets itself up, which reads as
 * an "Instructions updated · Undo" receipt. Chips keep routines and Bots that
 * talk to each other in view.
 */
export function BotsArt() {
  return (
    <>
      <ArtWindow style={{ left: 12, top: 10, width: 172, height: 250 }}>
        <div className="oa-bots-head oa-separator-bottom">
          <span className="oa-bots-name">
            <span className="oa-bots-avatar">
              <AvatarFace avatar={{ version: 1, shape: "drop", color: "peach" }} small />
            </span>
            Chief
          </span>
          <span className="oa-grow" />
          <ArtIcon icon={PanelRightOpen} />
          <ArtIcon icon={Ellipsis} />
        </div>
        <div role="group" aria-label="Chief's first chat" className="oa-bots-body oa-stack">
          <div aria-label="Chief asks what it should help with" role="group" className="oa-stack">
            <span>What should I help with?</span>
            <Bar width="82%" tone="soft" />
            <ul aria-label="Replies to tap" className="oa-bots-replies m-0 list-none p-0">
              <li className="oa-chip">
                <Bar width={34} tone="soft" />
              </li>
              <li className="oa-chip">
                <Bar width={26} tone="soft" />
              </li>
            </ul>
          </div>
          <div
            aria-label="Your answer"
            role="group"
            className="oa-bots-bubble oa-anim-pop"
            style={{ animationDelay: "0.6s" }}
          >
            <Bar width="90%" tone="ink" />
            <Bar width="62%" tone="ink" />
          </div>
          <div
            role="group"
            aria-label="Chief set itself up"
            className="oa-bots-receipt oa-anim-pop"
            style={{ animationDelay: "1.2s" }}
          >
            <span>Instructions updated · Undo</span>
          </div>
          <Bar width="74%" tone="soft" className="oa-anim-type" />
        </div>
      </ArtWindow>
      <ArtChip icon={CalendarClock} className="oa-bots-routine" style={{ left: 20, top: 206 }}>
        Every Sunday at 9:00 AM
      </ArtChip>
      <ArtChip icon={MessageSquare} className="oa-bots-routine" style={{ left: 20, top: 230 }}>
        COS replied
      </ArtChip>
      {/* A Bot chat shrunk into a bubble: a floating head with its unread count. */}
      <div
        role="group"
        aria-label="Chief in a bubble"
        className="oa-bots-head-bubble oa-anim-pop"
        style={{ right: 14, top: 44, animationDelay: "1.8s" }}
      >
        <AvatarFace avatar={{ version: 1, shape: "drop", color: "peach" }} />
        <span className="oa-bots-head-count">2</span>
      </div>
    </>
  );
}

/**
 * A Bot's Computer tab: the status line and Take over above its own Linux
 * (XFCE) screen, with the Bot's avatar resting where it last clicked.
 */
export function BotComputersArt() {
  return (
    <ArtWindow className="oa-bc" style={{ left: 12, top: 10, width: 172, height: 250 }}>
      <div className="oa-bc-bar oa-separator-bottom">
        <span className="oa-bc-mark">
          <AidenActivityMark mark="quad-shuffle" size={11} active={false} />
        </span>
        <Bar width={40} tone="soft" />
        <span className="oa-grow" />
        <ArtButton
          variant="ghost"
          icon={MousePointerClick}
          className="oa-anim-press"
          style={{ animationDelay: "1.2s" }}
        >
          Take over
        </ArtButton>
        <ArtIcon icon={PictureInPicture2} />
      </div>
      <div className="oa-bc-screen">
        <div className="oa-bc-panel">
          <span className="oa-bc-appmenu" aria-hidden />
          <Bar width={26} tone="soft" />
          <span className="oa-grow" />
          <Bar width={16} tone="ink" />
        </div>
        <div className="oa-bc-guest" style={{ left: 12, top: 20, width: 118 }}>
          <div className="oa-bc-guest-head oa-separator-bottom">
            <Bar width={40} tone="soft" />
            <span className="oa-grow" />
            <span className="oa-bc-win-controls" aria-hidden>
              <i />
              <i />
              <i />
            </span>
          </div>
          <div className="oa-stack" style={{ gap: 4, padding: "6px 8px 7px" }}>
            <Bar width="82%" />
            <Bar width="66%" tone="soft" />
            <Bar
              width="74%"
              tone="soft"
              className="oa-anim-type"
              style={{ animationDelay: "0.4s" }}
            />
          </div>
          <span className="oa-bc-target">
            <Bar width={24} tone="ink" />
          </span>
        </div>
        <span className="oa-bc-pointer oa-anim-float" style={{ left: 110, top: 66 }}>
          <AvatarFace avatar={{ version: 1, shape: "squircle", color: "aqua" }} small />
        </span>
      </div>
    </ArtWindow>
  );
}

/**
 * A workspace chat a scheduled task was made in: this morning's run arrives as a
 * "Scheduled task" card with the answer under it, and the composer carries the
 * chat's check-back and the task that posts here.
 */
export function ScheduledAutomationsArt() {
  return (
    <ArtWindow
      className="oa-schat"
      style={{ left: 10, top: 10, width: 176, height: "calc(100% + 20px)", minHeight: 260 }}
    >
      <div className="oa-schat-head oa-separator-bottom">
        <ArtIcon icon={MessageSquare} />
        <Bar width={58} tone="ink" />
      </div>
      <div
        className="oa-schat-chat"
        role="group"
        aria-label="A scheduled task's run in the chat it was made in"
      >
        <div className="oa-schat-bubble">
          <Bar width="100%" />
          <Bar width="56%" />
        </div>
        <div
          className="oa-schat-card oa-anim-pop"
          role="group"
          aria-label="Scheduled task card"
          style={{ animationDelay: "0.3s" }}
        >
          <ArtIcon icon={CalendarClock} />
          <span className="oa-schat-card-text">
            <span className="oa-strong">Scheduled task</span>
            <span>Every day at 9:00 AM</span>
          </span>
        </div>
        <div className="oa-schat-reply">
          <Bar width="94%" tone="ink" className="oa-anim-type" style={{ animationDelay: "0.8s" }} />
          <Bar width="100%" className="oa-anim-type" style={{ animationDelay: "0.98s" }} />
          <Bar width="62%" className="oa-anim-type" style={{ animationDelay: "1.16s" }} />
        </div>
      </div>
      <div className="oa-schat-foot">
        <div className="oa-row oa-schat-chips" role="list" aria-label="Chat chips">
          <span role="listitem">
            <ArtChip icon={AlarmClock} className="oa-anim-pop" style={{ animationDelay: "1.6s" }}>
              Checking back at 3:10 PM
            </ArtChip>
          </span>
          <span role="listitem">
            <ArtChip icon={CalendarClock}>next 9:00 AM</ArtChip>
          </span>
        </div>
        <ArtComposer style={{ position: "relative" }} />
      </div>
    </ArtWindow>
  );
}

/** A chat with a keep-going goal: a round's card in the transcript and the goal bar over the composer. */
export function KeepGoingArt() {
  return (
    <ArtWindow
      className="oa-goal"
      style={{ left: 10, top: 10, width: 176, height: "calc(100% + 20px)", minHeight: 220 }}
    >
      <div className="oa-goal-chat" role="group" aria-label="A chat working toward its goal">
        <div className="oa-goal-reply">
          <Bar width="92%" tone="ink" />
          <Bar width="70%" />
        </div>
        <div
          className="oa-goal-card oa-anim-pop"
          role="group"
          aria-label="Round card"
          style={{ animationDelay: "0.3s" }}
        >
          <ArtIcon icon={Repeat} />
          <span className="oa-strong">Keep going · round 3 of 50</span>
        </div>
        <div className="oa-goal-reply">
          <Bar width="96%" tone="ink" className="oa-anim-type" style={{ animationDelay: "0.8s" }} />
          <Bar width="100%" className="oa-anim-type" style={{ animationDelay: "0.98s" }} />
          <Bar width="54%" className="oa-anim-type" style={{ animationDelay: "1.16s" }} />
        </div>
      </div>
      <div className="oa-goal-foot">
        <div className="oa-goal-bar" role="group" aria-label="Goal bar">
          <span className="oa-goal-badge">
            <ArtIcon icon={Repeat} />
          </span>
          <span className="oa-goal-bar-text">
            <span className="oa-strong">Working · round 3 of 50</span>
            <Bar width="80%" />
          </span>
          <ArtButton variant="ghost">Pause</ArtButton>
        </div>
        <ArtComposer style={{ position: "relative" }} />
      </div>
    </ArtWindow>
  );
}

/** Dictating into the composer, with the system-wide pill and its on-device engine. */
export function VoiceDictationArt() {
  return (
    <>
      <div className="oa-composer oa-voice-composer" style={{ left: 12, top: 10, width: 170 }}>
        <div className="oa-row" style={{ gap: 3, flexWrap: "wrap", rowGap: 4 }}>
          <Bar width={44} tone="ink" className="oa-anim-type" />
          <Bar width={30} tone="ink" className="oa-anim-type" style={{ animationDelay: "0.3s" }} />
          <Bar width={38} tone="ink" className="oa-anim-type" style={{ animationDelay: "0.6s" }} />
          <Bar width={26} tone="soft" className="oa-anim-type" style={{ animationDelay: "0.9s" }} />
        </div>
        <div className="oa-composer-bar">
          <ArtChip icon={Cpu}>On-device</ArtChip>
          <span className="oa-grow" />
          <span className="oa-voice-mic">
            <ArtIcon icon={Mic} />
          </span>
        </div>
      </div>
      <ArtWindow raised className="oa-voice-pill" style={{ left: 30, top: 76 }}>
        <i className="oa-voice-rec" />
        <span className="oa-voice-wave">
          {[0, 0.3, 0.12, 0.45, 0.2, 0.36, 0.06, 0.28].map((delay) => (
            <i key={delay} className="oa-anim-bars" style={{ animationDelay: `${delay}s` }} />
          ))}
        </span>
        <span style={{ fontVariantNumeric: "tabular-nums" }}>0:04</span>
        <ArtIcon icon={X} />
      </ArtWindow>
    </>
  );
}

const PALETTE_COMMANDS: ReadonlyArray<{ title: string; icon: LucideIcon; command?: CommandId }> = [
  { title: "New chat", icon: MessageSquare, command: "chat.new" },
  { title: "Search chats", icon: MessageSquare, command: "chat.search" },
  { title: "Toggle terminal", icon: Wrench, command: "terminal.toggle" },
  { title: "Change model", icon: Search },
  { title: "Open Settings", icon: Settings, command: "settings.open" },
];

/** A command's default shortcut as this platform's palette prints it. */
function shortcut(command: CommandId, platform: ArtProps["platform"]): string {
  return prettyAcceleratorForPlatform(COMMAND_BY_ID[command].defaultBinding, platform);
}

/** The command palette, root mode, with the first command selected. */
export function CommandPaletteArt({ platform }: ArtProps) {
  return (
    <ArtWindow raised className="oa-cmd" style={{ left: 12, top: 10, width: 170 }}>
      <div className="oa-cmd-crumb">
        <span className="oa-cmd-key-badge">
          <ArtIcon icon={Keyboard} />
        </span>
        <span className="oa-strong" style={{ fontWeight: 600 }}>
          Commands
        </span>
        <span className="oa-grow" />
        <kbd className="oa-cmd-kbd">{shortcut("commandPalette.toggle", platform)}</kbd>
      </div>
      <div className="oa-cmd-search">
        <ArtIcon icon={Search} />
        <Bar width="62%" tone="soft" />
        <i className="oa-caret" />
      </div>
      <div className="oa-cmd-list">
        {PALETTE_COMMANDS.map(({ title, icon, command }, index) => (
          <div key={title} className={`oa-cmd-row${index === 0 ? " oa-selected" : ""}`}>
            <ArtIcon icon={icon} />
            <span className="oa-grow">{title}</span>
            {command ? (
              <span className="oa-cmd-shortcut">{shortcut(command, platform)}</span>
            ) : (
              <ArtIcon icon={ChevronRight} />
            )}
          </div>
        ))}
      </div>
    </ArtWindow>
  );
}

const VOICE_NOTE_BARS = [3, 6, 9, 5, 8, 11, 7, 4, 8, 6, 10, 5, 3, 6, 4];

/** A paired messenger chat with Aiden, in Aiden's own tokens. */
export function TelegramArt() {
  return (
    <ArtWindow className="oa-tg" style={{ left: 12, top: 10, width: 172, height: 250 }}>
      <div className="oa-tg-head oa-separator-bottom">
        <span className="oa-tg-avatar">
          <ArtIcon icon={Bot} />
        </span>
        <span className="oa-strong">Aiden</span>
        <span className="oa-grow" />
        <ArtChip icon={Link2}>Paired</ArtChip>
      </div>
      <div className="oa-tg-body">
        <div className="oa-tg-bubble">
          <Bar width={96} tone="soft" />
          <Bar width={62} tone="soft" />
        </div>
        <div
          className="oa-tg-bubble oa-tg-voice oa-anim-pop"
          data-out=""
          style={{ animationDelay: "0.6s" }}
        >
          <span className="oa-tg-play">
            <ArtIcon icon={Play} />
          </span>
          <svg aria-hidden="true" viewBox="0 0 60 12" width="60" height="12">
            {VOICE_NOTE_BARS.map((height, index) => (
              <rect key={index} x={index * 4} y={6 - height / 2} width="2" height={height} rx="1" />
            ))}
          </svg>
          <span>0:07</span>
        </div>
        <div className="oa-tg-input">
          <Bar width="58%" tone="soft" />
          <span className="oa-grow" />
          <span className="oa-send">
            <ArtIcon icon={Send} />
          </span>
        </div>
      </div>
    </ArtWindow>
  );
}

/** QR modules for the pairing card: a stylised, static code with three finder corners. */
const PAIRING_QR = ["1110101", "1010010", "1110111", "0001010", "1011101", "0100110", "1101011"];

/** A paired phone beside the desktop's one-time pairing code. */
export function AidenOnTheGoArt() {
  return (
    <>
      <div className="oa-otg-phone" style={{ left: 12, top: 10, width: 62, height: 150 }}>
        <i className="oa-otg-notch" />
        <div className="oa-otg-screen">
          <div className="oa-ws-bubble" style={{ width: "74%", padding: "4px 5px", gap: 3 }}>
            <Bar width="100%" />
            <Bar width="56%" />
          </div>
          <div className="oa-stack" style={{ gap: 3, marginTop: 7 }}>
            <Bar width="92%" tone="soft" />
            <Bar width="100%" tone="soft" />
            <Bar width="70%" tone="soft" />
            <Bar width="84%" tone="soft" />
          </div>
        </div>
      </div>
      <ArtWindow raised className="oa-otg-card" style={{ left: 82, top: 18, width: 100 }}>
        <div className="oa-row" style={{ gap: 6 }}>
          <svg
            aria-hidden="true"
            className="oa-otg-qr"
            viewBox="0 0 7 7"
            width="26"
            height="26"
            shapeRendering="crispEdges"
          >
            {PAIRING_QR.flatMap((row, y) =>
              [...row].map((cell, x) =>
                cell === "1" ? <rect key={`${x}-${y}`} x={x} y={y} width="1" height="1" /> : null,
              ),
            )}
          </svg>
          <span className="oa-stack" style={{ gap: 4, flex: 1 }}>
            <Bar width="92%" tone="ink" />
            <Bar width="64%" tone="soft" />
          </span>
        </div>
        <span className="oa-otg-label">Enter this code instead</span>
        <div className="oa-otg-code">
          {["7K3Q", "M9TX", "4F2B"].map((group) => (
            <span key={group}>{group}</span>
          ))}
        </div>
        <span className="oa-otg-label" style={{ marginTop: 5 }}>
          Expires in 4:52
        </span>
      </ArtWindow>
    </>
  );
}

/** Heatmap intensity (0–4) for the activity grid: seven days down, weeks across. */
const ACTIVITY_LEVELS =
  "01201300214031002431" +
  "12030421032410213042" +
  "02413204130421043012" +
  "13024012403120134201" +
  "20134210230413201324" +
  "01203100120310021201" +
  "00102001010200100100";

const TOKEN_MIX = [
  { label: "Input", share: 46 },
  { label: "Output", share: 28 },
  { label: "Cached", share: 26 },
] as const;

/** The private usage profile: model activity, token mix, and the top model. */
export function UsageProfileArt() {
  return (
    <ArtWindow className="oa-usage" style={{ left: 12, top: 10, width: 200, height: 250 }}>
      <div className="oa-row">
        <span className="oa-strong">Model activity</span>
        <ArtChip icon={Lock} style={{ marginLeft: 6 }}>
          On-device
        </ArtChip>
      </div>
      <div className="oa-usage-split">
        <div className="oa-usage-heatmap">
          {Array.from({ length: 7 * 12 }, (_, index) => {
            const row = index % 7;
            const week = Math.floor(index / 7);
            return <i key={index} data-level={ACTIVITY_LEVELS[row * 20 + week]} />;
          })}
        </div>
        <div className="oa-usage-mix">
          <span>Token mix</span>
          <span className="oa-usage-mix-bar">
            {TOKEN_MIX.map(({ label, share }, index) => (
              <i key={label} data-index={index} style={{ width: `${share}%` }} />
            ))}
          </span>
          {TOKEN_MIX.map(({ label, share }, index) => (
            <span key={label} className="oa-row" style={{ gap: 3 }}>
              <i className="oa-usage-dot" data-index={index} />
              <Bar width={22} tone="soft" />
              <span className="oa-grow" />
              <span className="oa-usage-pct">{share}%</span>
            </span>
          ))}
        </div>
      </div>
      <div className="oa-usage-models">
        {[
          { id: "anthropic", label: "Anthropic", share: "86%" },
          { id: "openai", label: "OpenAI", share: "54%" },
        ].map((model) => (
          <span key={model.id} className="oa-row" style={{ gap: 5 }}>
            <ProviderIcon
              providerId={model.id}
              providerLabel={model.label}
              className="oa-usage-provider"
            />
            <Bar width={40} />
            <span className="oa-usage-meter">
              <i style={{ width: model.share }} />
            </span>
          </span>
        ))}
      </div>
    </ArtWindow>
  );
}

/** The presets that paint the theme tiles, each in its signature scheme (as Appearance shows them). */
const THEME_TILES: ReadonlyArray<{ id: ThemePresetId; scheme: "light" | "dark" }> = [
  { id: "aiden", scheme: "light" },
  { id: "berry", scheme: "light" },
  { id: "moss", scheme: "light" },
  { id: "paper", scheme: "light" },
  { id: "dusk", scheme: "dark" },
  { id: "midnight", scheme: "dark" },
];

const AIDEN_PRESET = THEME_PRESETS.find((preset) => preset.id === "aiden")!;

const APPEARANCE_MODES: ReadonlyArray<{
  label: string;
  icon: LucideIcon;
  schemes: ReadonlyArray<"light" | "dark">;
}> = [
  { label: "System", icon: Monitor, schemes: ["light", "dark"] },
  { label: "Light", icon: Sun, schemes: ["light"] },
  { label: "Dark", icon: Moon, schemes: ["dark"] },
];

/** Appearance settings: the System / Light / Dark picker and the preset theme tiles. */
export function ThemesArt() {
  return (
    <>
      <div className="oa-themes-modes" style={{ left: 10, top: 12, width: 132 }}>
        {APPEARANCE_MODES.map(({ label, icon, schemes }, index) => (
          <span key={label} className="oa-themes-mode">
            <span className="oa-themes-mode-preview">
              {schemes.map((scheme) => {
                const palette = AIDEN_PRESET[scheme];
                return (
                  <span key={scheme} style={{ background: palette.raised }}>
                    <i style={{ background: palette.sidebar }} />
                    <b style={{ background: palette.secondary }} />
                  </span>
                );
              })}
            </span>
            <span className={`oa-themes-label${index === 0 ? " oa-selected" : ""}`}>
              <ArtIcon icon={icon} />
              {label}
            </span>
          </span>
        ))}
      </div>
      <div className="oa-themes-grid" style={{ left: 154, top: 12, width: 126 }}>
        {THEME_TILES.map(({ id, scheme }) => {
          const preset = THEME_PRESETS.find((entry) => entry.id === id)!;
          const palette = preset[scheme];
          const selected = id === "aiden";
          return (
            <span key={id} className="oa-themes-tile">
              <span
                className="oa-themes-swatch"
                style={{ background: palette.canvas, color: palette.foreground }}
              >
                Aa
                <i style={{ background: palette.accent }} />
                {selected ? (
                  <span className="oa-themes-check oa-anim-pop">
                    <ArtIcon icon={Check} />
                  </span>
                ) : null}
              </span>
              <span className={`oa-themes-label${selected ? " oa-selected" : ""}`}>
                {preset.label}
              </span>
            </span>
          );
        })}
      </div>
    </>
  );
}

const CHAT_CONTROL_ROWS = [
  { label: "Memory", on: true },
  { label: "Web Search", on: false },
  { label: "Skills", on: true },
] as const;

/** A reply that answers a settings request with a live settings card in the chat. */
export function ChatControlsArt() {
  const { platform } = useAppCapabilities();
  return (
    <>
      <div className="oa-ctl-ask" style={{ right: 12, top: 10, width: 96 }}>
        <Bar width="100%" />
      </div>
      <div
        className="oa-stack"
        style={{ position: "absolute", left: 12, top: 30, width: 150, gap: 4 }}
      >
        <Bar width="92%" tone="soft" />
        <Bar width="58%" tone="soft" />
      </div>
      <ArtWindow raised className="oa-ctl-card" style={{ left: 12, top: 52, width: 176 }}>
        <div className="oa-ctl-head oa-separator-bottom">
          <ArtIcon icon={Settings} />
          <span className="oa-strong">Settings</span>
          <span className="oa-grow" />
          <ArtChip icon={Monitor}>{thisComputerLabel(platform)}</ArtChip>
        </div>
        {CHAT_CONTROL_ROWS.map(({ label, on }, index) => (
          <div key={label} className="oa-ctl-row">
            <span className="oa-grow">{label}</span>
            <span
              className={index === 1 ? "oa-anim-press" : undefined}
              style={{ display: "inline-flex" }}
            >
              <Toggle on={on} />
            </span>
          </div>
        ))}
      </ArtWindow>
    </>
  );
}

/** The paired-project clone dialog, cropped to its destination and explicit file choices. */
export function PeerProjectsArt() {
  const { platform } = useAppCapabilities();
  return (
    <ArtWindow raised className="oa-otg-card" style={{ left: 14, top: 12, width: 172 }}>
      <span className="oa-row" style={{ gap: 6 }}>
        <ArtIcon icon={Folder} />
        <span className="oa-mono">Add project</span>
      </span>
      <div className="oa-row" style={{ gap: 5, marginTop: 5 }}>
        <ArtChip icon={Monitor}>{thisComputerLabel(platform)}</ArtChip>
        <ArtIcon icon={ChevronRight} />
        <ArtChip icon={Monitor}>Studio</ArtChip>
      </div>
      <div className="oa-row" style={{ gap: 5, marginTop: 6 }}>
        <ArtIcon icon={Folder} />
        <Bar width="70%" tone="soft" />
      </div>
      <div className="oa-stack" style={{ gap: 5, marginTop: 6 }}>
        <span className="oa-row" style={{ gap: 5 }}>
          <Radio />
          <span className="oa-mono">.env</span>
          <Bar width="40%" tone="soft" />
        </span>
        <span className="oa-row" style={{ gap: 5 }}>
          <Radio />
          <Bar width="55%" tone="soft" />
        </span>
      </div>
      <ArtButton variant="primary" style={{ marginTop: 7, justifySelf: "end" }}>
        Clone project
      </ArtButton>
    </ArtWindow>
  );
}
