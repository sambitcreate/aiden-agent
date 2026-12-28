export const LINKS = {
  privacy: "/privacy",
  terms: "/terms",
  providers: "/providers",
  deepResearch: "/deep-research",
  localAi: "/local-ai",
  agentMode: "/agent-mode",
  shortcuts: "/shortcuts",
  bots: "/bots",
  tour: "/a-day-with-aiden",
  download: "/#download",
  agentBetaDownload:
    "https://github.com/sambitcreate/aiden-agent/releases/latest/download/Aiden-Agent-Beta-arm64.dmg",
  releases: "https://github.com/sambitcreate/aiden-agent/releases/latest",
  agentRepo: "https://github.com/sambitcreate/aiden-agent",
  linuxGuide: "https://github.com/sambitcreate/aiden-agent/blob/main/docs/linux.md",
  creator: "https://sambitbiswas.com/#aiden",
  support: "mailto:hey@sambitbiswas.com",
  github: "https://github.com/sambitcreate/aiden-agent",
};

export const INSTALL_COMMAND =
  "curl -fsSL https://raw.githubusercontent.com/sambitcreate/aiden-agent/main/install.sh | sh";

export const SITE_UPDATED = "2026-12-08";

export function formatDate(dateStr: string): string {
  const [year, month, day] = dateStr.split("-").map(Number);
  const months = [
    "January",
    "February",
    "March",
    "April",
    "May",
    "June",
    "July",
    "August",
    "September",
    "October",
    "November",
    "December",
  ];
  return `${months[month - 1]} ${day}, ${year}`;
}

export const providerGroups = [
  "OpenAI",
  "ChatGPT sign-in",
  "Anthropic",
  "Google Gemini",
  "Google Antigravity",
  "xAI",
  "OpenRouter - 400+ AI models",
  "DeepSeek",
  "Apple Foundation Models (Mac)",
  "Ollama",
  "LM Studio",
  "OpenAI-compatible endpoints",
] as const;

export const providerLogos = {
  openai: { name: "OpenAI", src: "/assets/provider-logos/openai.svg" },
  claude: { name: "Claude", src: "/assets/provider-logos/claude-color.svg" },
  gemini: { name: "Gemini", src: "/assets/provider-logos/gemini-color.svg" },
  openrouter: { name: "OpenRouter", src: "/assets/provider-logos/openrouter.svg" },
  ollama: { name: "Ollama", src: "/assets/provider-logos/ollama.svg" },
  lmstudio: { name: "LM Studio", src: "/assets/provider-logos/lmstudio.svg" },
  deepseek: { name: "DeepSeek", src: "/assets/provider-logos/deepseek-color.svg" },
  qwen: { name: "Qwen", src: "/assets/provider-logos/qwen-color.svg" },
  kimi: { name: "Kimi", src: "/assets/provider-logos/moonshot.svg" },
  zai: { name: "Z.ai", src: "/assets/provider-logos/zai.svg" },
  gemma: { name: "Gemma", src: "/assets/provider-logos/gemma-color.svg" },
  antigravity: { name: "Google Antigravity", src: "/assets/provider-logos/antigravity.svg" },
  xai: { name: "xAI", src: "/assets/provider-logos/xai.svg" },
  apple: {
    name: "Apple Foundation Models",
    src: "/assets/provider-logos/apple-foundation-models.svg",
  },
} as const;

export type ProviderLogoKey = keyof typeof providerLogos;

export type ProviderLogoGroup = {
  title: string;
  logos: readonly ProviderLogoKey[];
};

const providerLogoGroups = [
  {
    title: "Hosted and subscription sign-in",
    logos: ["openai", "claude", "gemini", "antigravity", "xai"],
  },
  {
    title: "Routed and model families",
    logos: ["openrouter", "deepseek", "qwen", "kimi", "zai", "gemma"],
  },
  {
    title: "Local runtimes",
    logos: ["ollama", "lmstudio"],
  },
] satisfies readonly ProviderLogoGroup[];

export type Screenshot = {
  src: string;
  width: number;
  height: number;
  alt: string;
};

export const screenshots = {
  workspace: {
    src: "/assets/screens/workspace-light.webp",
    width: 1800,
    height: 1108,
    alt: "Aiden desktop app fixing a slow pricing page, with the code change open in the Changes panel beside the chat",
  },
  workspaceDark: {
    src: "/assets/screens/workspace-dark.webp",
    width: 1800,
    height: 1108,
    alt: "Aiden desktop app in dark mode with a coding chat and its diff side by side",
  },
  chat: {
    src: "/assets/screens/chat-light.webp",
    width: 1800,
    height: 1108,
    alt: "Aiden chat transcript summarising the steps it took and a before-and-after table",
  },
  botChat: {
    src: "/assets/screens/bot-chat-light.webp",
    width: 1800,
    height: 1108,
    alt: "Chief of Staff Bot laying out the day and offering to send a morning brief every weekday",
  },
  botChatTile: {
    src: "/assets/screens/bot-chat-tile-light.webp",
    width: 1440,
    height: 1240,
    alt: "Chief of Staff Bot laying out the day and offering to send a morning brief every weekday",
  },
  bots: {
    src: "/assets/screens/bots-light.webp",
    width: 1800,
    height: 1108,
    alt: "Starter Bots in Aiden: Chief of Staff, Meal Planner, Inbox Helper and more",
  },
  subagents: {
    src: "/assets/screens/subagents-light.webp",
    width: 1600,
    height: 1312,
    alt: "Three Aiden subagents working at once, with their live progress in a tray above the message box",
  },
  keyboard: {
    src: "/assets/screens/keyboard-light.webp",
    width: 1360,
    height: 1507,
    alt: "Aiden keyboard shortcuts list with search",
  },
  models: {
    src: "/assets/screens/models-light.webp",
    width: 1100,
    height: 768,
    alt: "Aiden model picker listing OpenAI, OpenRouter, xAI and local LM Studio models, with details for the selected one",
  },
  providers: {
    src: "/assets/screens/providers-light.webp",
    width: 1600,
    height: 1216,
    alt: "Aiden Providers settings listing OpenAI, Anthropic, Google, xAI, OpenRouter and DeepSeek",
  },
  limits: {
    src: "/assets/screens/limits-light.webp",
    width: 1600,
    height: 968,
    alt: "Aiden Limits and spending settings with dollar limits per chat, per Bot and per routine run",
  },
  connectors: {
    src: "/assets/screens/connectors-light.webp",
    width: 1600,
    height: 968,
    alt: "Aiden Connectors directory with Composio, Linear, Atlassian, Canva and Figma",
  },
  iosChat: {
    src: "/assets/screens/ios-chat.webp",
    width: 603,
    height: 1311,
    alt: "Aiden On The Go on iPhone showing a coding answer from the paired Mac",
  },
  // Android screenshot composited into the Pixel 10 Pro frame from Android Studio's device art
  // (Apache License 2.0). The unframed source stays in android-bots.webp.
  androidBots: {
    src: "/assets/screens/android-bots-pixel.webp",
    width: 600,
    height: 1263,
    alt: "Aiden On The Go on a Pixel phone listing Bots",
  },
} satisfies Record<string, Screenshot>;

export type ScreenshotKey = keyof typeof screenshots;

export const providerStrip = [
  { logo: "openai", label: "OpenAI" },
  { logo: "openai", label: "ChatGPT sign-in" },
  { logo: "claude", label: "Anthropic" },
  { logo: "gemini", label: "Google Gemini" },
  { logo: "antigravity", label: "Google Antigravity", badge: "beta" },
  { logo: "xai", label: "xAI" },
  { logo: "deepseek", label: "DeepSeek" },
  { logo: "openrouter", label: "OpenRouter" },
  { logo: "ollama", label: "Ollama" },
  { logo: "lmstudio", label: "LM Studio" },
] as const satisfies readonly { logo: ProviderLogoKey; label: string; badge?: string }[];

export type BentoTile = {
  id: string;
  kicker: string;
  title: string;
  body: string;
  href: string;
  size: "wide" | "tall" | "half" | "third";
  tone?: "violet" | "mint";
  image?: ScreenshotKey;
  /** Shows the iPhone and Pixel screenshots in their device frames instead of `image`. */
  phones?: true;
  logos?: readonly ProviderLogoKey[];
};

export const bentoTiles = [
  {
    id: "folders",
    kicker: "In your folders",
    title: "Changes you can see before they land",
    body: "Give each folder Ask first, Full access or No access. The diff, files and terminal sit beside the chat.",
    href: "/agent-mode",
    size: "wide",
    image: "chat",
  },
  {
    id: "phone",
    kicker: "On your phone · private beta",
    title: "Approve from anywhere",
    body: "Questions and approvals reach your iPhone or Android phone. The work keeps running on your own computer.",
    href: "/bots",
    size: "tall",
    tone: "violet",
    phones: true,
  },
  {
    id: "bots",
    kicker: "Bots",
    title: "Routines that ask first",
    body: "A Bot proposes the routine and waits for your yes. Passwords, codes and payments always come back to you.",
    href: "/bots",
    size: "half",
    tone: "mint",
    image: "botChat",
  },
  {
    id: "follow-through",
    kicker: "Follow-through",
    title: "Keeps going until it is done",
    body: "Helpers work in parallel, and Aiden follows your pull request until the checks pass.",
    href: "/agent-mode",
    size: "half",
    image: "subagents",
  },
  {
    id: "plans",
    kicker: "Plans you already pay for",
    title: "Sign in with ChatGPT",
    body: "Use your ChatGPT subscription instead of a separate API key. Google Antigravity joins as an agent over ACP, in beta.",
    href: "/providers",
    size: "third",
    tone: "violet",
    logos: ["openai", "antigravity"],
  },
  {
    id: "models",
    kicker: "Models",
    title: "Any model, per chat",
    body: "Hosted, routed or fully local. Each chat keeps the model you picked.",
    href: "/providers",
    size: "third",
    image: "models",
  },
  {
    id: "limits",
    kicker: "Limits",
    title: "Dollar caps you set",
    body: "Per chat, per Bot each month, and per routine run. Usage limits wait instead of switching models.",
    href: "/providers",
    size: "third",
    image: "limits",
  },
] as const satisfies readonly BentoTile[];

export const setupSteps = [
  { title: "Pick a folder", body: "Choose a project and how much Aiden may touch." },
  { title: "Ask in plain words", body: '"The pricing page feels slow on phones. Can you fix it?"' },
  {
    title: "Review every change",
    body: "Read the diff, approve it, and commit when you are happy.",
  },
] as const;

export const trustPillars = [
  {
    title: "Chats live on your computer",
    body: "Conversations, settings, and memory stay in local app storage instead of somebody else's cloud.",
  },
  {
    title: "Keys stay in the system vault",
    body: "Provider keys use the encrypted credential store of macOS or Linux, never a plain file.",
  },
  {
    title: "You approve what runs",
    body: "Each workspace has its own access level, and risky steps wait for your OK on the desktop or your phone.",
  },
] as const;

export type SubpageBackground = "bg-2" | "bg-3" | "bg-4" | "bg-5";

export const subpages = {
  "/bots": {
    background: "bg-3" satisfies SubpageBackground,
    eyebrow: "Bots",
    title: "Bots that do the recurring work for you.",
    seoTitle: "AI Bots with Routines on Mac",
    summary:
      "A Bot is a helper with its own name, memory, instructions, and permissions. It keeps one long conversation, runs routines, and asks you before it does anything you have not allowed.",
    seoDescription:
      "Create Aiden Bots on Mac and Linux with their own memory, scheduled routines, wake-ups, browser sign-in, spending limits, and phone check-ins.",
    image: "botChat",
    primary:
      "Start from a ready-made Bot such as Chief of Staff or Meal Planner, or make your own. A Bot can suggest a routine in its chat, and it only runs once you accept it. Routines retry passing failures, pause after repeated ones, and tell you when only you can fix something.",
    bullets: [
      "Routines on a schedule, when a file changes in the Bot folder, or when the routine link is called",
      "One-time wake-ups a Bot can set for itself, each with a Cancel button",
      "Quiet hours and a daily limit on interruptions",
      "Lessons it learns from your corrections, kept only with your OK, with Undo",
      "Sign in to sites in the Bot browser without the model ever seeing your password",
      "Bot computers on Apple silicon: an opt-in Mac VM the Bot can see and use",
    ],
    proof: ["Memory", "Routines", "Wake-ups", "Approvals"],
  },
  "/deep-research": {
    background: "bg-2" satisfies SubpageBackground,
    eyebrow: "Web research",
    title: "Search the web and read the pages, with sources.",
    seoTitle: "AI Web Research on Mac and Linux",
    summary:
      "Turn on Web Search in a chat and Aiden can search through Exa or another route you set up, read public pages, and answer with the sources it used.",
    seoDescription:
      "Use Aiden on Mac and Linux to search the web, read public pages, and pull exact values with the page line they came from, using your own search routes.",
    image: "chat",
    primary:
      "Web Search is set per chat. When it is on, the agent can search, open a public page, and read it. An opt-in extract mode, set up with your own Cloudflare account, returns only the values it asked for, each with the page line it came from.",
    bullets: [
      "Exa search by default, with more search providers you can add in Settings",
      "Reads public web pages, never one on your own computer or private network",
      "Extract mode marks a value that is not on the page as a guess, never as read",
      "Bots can search the web too",
      "Search is off unless you turn it on",
      "The headless Aiden server can search the web too",
    ],
    proof: ["Search", "Read", "Extract", "Cite"],
  },
  "/providers": {
    background: "bg-3" satisfies SubpageBackground,
    eyebrow: "Providers",
    title: "One model picker for every AI you already use.",
    seoTitle: "AI Model Providers for Mac and Linux",
    summary:
      "Aiden connects hosted providers, OpenRouter, local runtimes, Apple models, and compatible endpoints from one Providers page, and each chat keeps the model you chose.",
    seoDescription:
      "Connect OpenAI, ChatGPT sign-in, Anthropic, Google, xAI, OpenRouter, DeepSeek, Ollama, LM Studio, and Apple models in one Mac and Linux AI app.",
    image: "providers",
    primary:
      "Sign in with an API key or with an account you already pay for, like ChatGPT or Google Antigravity. Keys go into the system credential store. The Model Pad lets you arrange your models by capability and pace, and spending limits count only pay-as-you-go keys.",
    bullets: [
      "Sign in with ChatGPT to use the subscription you already pay for, no API key needed",
      "OpenAI, Anthropic, Google Gemini, xAI, DeepSeek, and more from the built-in catalog",
      "OpenRouter access to hundreds of routed models",
      "Google Antigravity, Google’s coding agent, driven over the Agent Client Protocol (ACP) and billed to your Antigravity plan (beta)",
      "Ollama, LM Studio, Apple Foundation Models on the Mac, and any OpenAI-compatible endpoint",
      "Dollar limits per chat, per Bot per month, and per routine run, for pay-as-you-go keys",
      "A usage limit makes replies wait for the reset, never switch models",
    ],
    proof: ["Hosted", "Routed", "Apple", "Local"],
    logoGroups: providerLogoGroups,
  },
  "/local-ai": {
    background: "bg-4" satisfies SubpageBackground,
    eyebrow: "Local AI",
    title: "Run the whole agent on your own computer.",
    seoTitle: "Local AI Models on Mac and Linux",
    summary:
      "Use Ollama, LM Studio, and Apple Foundation Models for chats, coding, and Bots, with on-device voice and no Aiden account.",
    seoDescription:
      "Run Aiden with local AI on Mac and Linux using Ollama, LM Studio, Apple Foundation Models, on-device dictation, and local chat history.",
    image: "models",
    primary:
      "A fully local session can use a local model, on-device dictation, no remote connectors, and web search off. Aiden reads which local models are loaded and what they can do, such as vision or tool use.",
    bullets: [
      "Ollama and LM Studio with model refresh and load checks",
      "Apple Foundation Models on supported Macs",
      "vLLM, llama.cpp, or any server with an OpenAI-compatible endpoint",
      "On-device Parakeet dictation, on the GPU on Apple silicon",
      "Local chat history and memory",
      "No Aiden cloud account required",
    ],
    proof: ["Ollama", "LM Studio", "Apple", "On-device voice"],
    logoGroups: [
      {
        title: "Local runtime presets",
        logos: ["ollama", "lmstudio"],
      },
      {
        title: "Open models you can run",
        logos: ["qwen", "deepseek", "gemma", "kimi"],
      },
    ] satisfies readonly ProviderLogoGroup[],
  },
  "/agent-mode": {
    background: "bg-5" satisfies SubpageBackground,
    eyebrow: "Agent",
    title: "An AI coding agent that shows its work.",
    seoTitle: "AI Coding Agent for Mac and Linux",
    summary:
      "Aiden works inside the folders you choose. It reads, edits, and runs commands within the access you set, and keeps the diff, terminal, and files beside the chat.",
    seoDescription:
      "Aiden is an AI coding agent for Mac and Linux with workspace access levels, subagents, Git review, a terminal, connectors, and background jobs.",
    image: "workspace",
    primary:
      "Every workspace has an access level. In Ask mode, edits and commands wait for your OK. Subagents can split a job, background jobs report when they finish, /follow keeps a chat on its pull request until it merges, and /until reruns a check until it passes.",
    bullets: [
      "Folders, scratch workspaces, or isolated Git worktrees",
      "Up to four subagents: scout, planner, reviewer, and implementer",
      "Changes, Files, Terminal, and Browser panels beside the chat, with commit and push",
      "Connectors for Linear, Notion, GitHub, Figma, and any MCP server",
      "Replies retry passing errors and pick up where they were cut off",
      "Workspace Artifacts: small live pages, like open PRs, kept beside the chat",
    ],
    proof: ["Read", "Edit", "Run", "Review"],
  },
  "/shortcuts": {
    background: "bg-2" satisfies SubpageBackground,
    eyebrow: "Keyboard",
    title: "Every part of Aiden works from the keyboard.",
    seoTitle: "AI App Keyboard Shortcuts for Mac",
    summary:
      "Command K searches commands, chats, models, settings, Bots, and places. Arrow keys move through the sidebar, F6 moves between areas, and every key can be changed.",
    seoDescription:
      "Learn Aiden keyboard shortcuts for Mac and Linux: the Command K palette, sidebar arrows, F6 areas, approval keys, find in chat, and custom keys.",
    image: "keyboard",
    primary:
      "Shortcuts show in the menus, in the command palette, and in one searchable list. Change any of them in Settings, and global hotkeys apply only when the new key is free.",
    bullets: [
      "Command K for commands, chats, models, providers, settings, and Bots",
      "Command / lists every key",
      "F6 moves between the sidebar, conversation, message box, and side panel",
      "Command F finds text in a chat",
      "Up arrow fixes and resends your last message",
      "Shift F10 opens a row menu, just like a right-click",
    ],
    proof: ["Palette", "Arrows", "Areas", "Custom keys"],
  },
  "/raycast-ai-alternative": {
    background: "bg-3" satisfies SubpageBackground,
    eyebrow: "Comparison",
    title: "A Raycast AI alternative for people who want an agent.",
    seoTitle: "Raycast AI Alternative",
    summary:
      "Raycast is a broad launcher. Aiden is a dedicated AI workspace with your own provider keys, local models, Bots, and an agent that can work in your folders.",
    seoDescription:
      "Compare Aiden as a Raycast AI alternative: bring your own provider keys, local models, Bots with routines, and a coding agent on Mac and Linux.",
    image: "chat",
    primary:
      "If you mostly want quick answers from a launcher, Raycast is great. If you want chats that stay on your computer, a choice of models per chat, and an agent that can read and change your projects, Aiden is built for that.",
    bullets: [
      "Bring your own OpenAI, Anthropic, Google, OpenRouter, and local providers",
      "Local chat history instead of an Aiden cloud account",
      "Workspaces, subagents, and Git review for real projects",
      "Bots with memory and routines",
      "Command K palette and full keyboard control",
      "Runs on Mac and Linux, with a headless server too",
    ],
    proof: ["BYO keys", "Local-first", "Agent", "Bots"],
  },
  "/chatgpt-for-mac-alternative": {
    background: "bg-4" satisfies SubpageBackground,
    eyebrow: "Comparison",
    title: "A ChatGPT for Mac alternative for multi-model work.",
    seoTitle: "ChatGPT for Mac Alternative",
    summary:
      "Aiden keeps a calm desktop chat like ChatGPT, while letting you choose hosted, routed, Apple, and local models, and work inside your own folders.",
    seoDescription:
      "Compare Aiden as a ChatGPT for Mac alternative with many model providers, local models, Bots, a coding agent, and chats kept on your computer.",
    image: "workspaceDark",
    primary:
      "You can still sign in with ChatGPT for Codex models, and add Claude, Gemini, OpenRouter, or a local model next to it. Each chat keeps its own model, and your history stays on your computer.",
    bullets: [
      "ChatGPT sign-in plus Anthropic, Google, xAI, OpenRouter, and local models",
      "Each chat keeps the model you picked",
      "Local chat history and encrypted key storage",
      "An agent that can edit and run code in a folder you choose",
      "Bots and phone apps for when you are away from the desk",
      "Spending limits per chat, per Bot, and per routine run",
    ],
    proof: ["ChatGPT", "Claude", "Gemini", "Local"],
  },
  "/ollama-mac-client": {
    background: "bg-5" satisfies SubpageBackground,
    eyebrow: "Use case",
    title: "A polished Ollama client for Mac and Linux.",
    seoTitle: "Ollama Client for Mac and Linux",
    summary:
      "Use local Ollama models for chat, coding, and Bots in the same app where you keep history, attachments, and hosted-model fallback.",
    seoDescription:
      "Use Aiden as an Ollama client on Mac and Linux for local model chat, coding agent work, Bots, model refresh, and hosted-model fallback.",
    image: "models",
    primary:
      "Aiden treats local runtimes as first-class providers. Refresh models, see what each one can do, and switch a single chat to a hosted model when a task needs more.",
    bullets: [
      "Ollama and LM Studio presets",
      "Model refresh and loaded-model checks",
      "Local models for chats, coding work, and Bots",
      "Switch one chat to a hosted model without changing the others",
    ],
    proof: ["Ollama", "Local models", "Agent", "History"],
  },
} as const;

export type SubpagePath = keyof typeof subpages;

export const routePaths = [
  "/",
  "/privacy",
  "/terms",
  "/bots",
  "/deep-research",
  "/providers",
  "/local-ai",
  "/agent-mode",
  "/shortcuts",
  "/raycast-ai-alternative",
  "/chatgpt-for-mac-alternative",
  "/ollama-mac-client",
  "/a-day-with-aiden",
] as const;

export const faqItems = [
  {
    question: "What is Aiden?",
    answer:
      "Aiden is a desktop AI workspace for Mac and Linux. You chat with the models you choose, let an agent work inside folders you pick, and run Bots that handle recurring jobs. It is built on the open Pi agent runtime.",
  },
  {
    question: "How do I get it?",
    answer:
      "Download the signed beta for Apple silicon Macs, or the AppImage, .deb, or .rpm build for Linux on x64 and arm64 from the latest release. The Mac app and AppImages update themselves; .deb and .rpm builds update through your package manager.",
  },
  {
    question: "Which AI providers does Aiden support?",
    answer:
      "OpenAI (with an API key or your ChatGPT sign-in), Anthropic, Google, xAI, DeepSeek, OpenRouter, Google Antigravity, Ollama, LM Studio, Apple Foundation Models on the Mac, and any OpenAI-compatible endpoint.",
  },
  {
    question: "Where are my chats and keys stored?",
    answer:
      "Chats, settings, and memory stay on your computer. Provider keys use the encrypted credential store of macOS or Linux. Requests go only to the provider or local model you choose for a chat.",
  },
  {
    question: "Can Aiden change my files?",
    answer:
      "Only inside a workspace folder you add, and only with the access you give it. In Ask mode every edit and command waits for your OK, and the Changes panel shows exactly what changed.",
  },
  {
    question: "Is there a phone app?",
    answer:
      "Aiden On The Go for iPhone, iPad, and Android pairs with your own computer over your local network or Tailscale. It is in private beta.",
  },
  {
    question: "Can I control what it spends?",
    answer:
      "Yes. In the desktop app, set dollar limits per chat, per Bot per month, and per routine run. Only pay-as-you-go API keys count, and only you can allow more.",
  },
  {
    question: "Does Aiden need an account?",
    answer:
      "No Aiden account is needed. You bring your own provider accounts, or run everything locally.",
  },
] as const;
