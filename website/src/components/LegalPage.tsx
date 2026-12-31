import { LINKS, SITE_UPDATED, formatDate } from "../content";

type LegalSection = {
  heading: string;
  body: string[];
};

const PRIVACY_UPDATED = "2026-12-08";

const privacySections: LegalSection[] = [
  {
    heading: "Overview",
    body: [
      "Aiden is a local-first desktop app for Mac and Linux for using AI providers you choose, with an optional iPhone and iPad companion called Aiden On The Go. It is run by its maintainer, Sambit Biswas, as an independent project. We do not sell, rent, or share personal information, and we do not run an Aiden account system or cloud chat service. Aiden On The Go connects directly to an Aiden Agent installation that you choose and control; Aiden does not provide a hosted relay or central synchronization service for that connection.",
      "This policy explains what Aiden keeps on your computer, the anonymous usage analytics the app sends unless you turn them off, and what happens when you connect third-party services.",
    ],
  },
  {
    heading: "Information we never collect",
    body: [
      "We never collect your chats, prompts, uploaded files, model responses, provider API keys, passwords, file or folder names, workspace contents, contact lists, precise location, or payment information.",
      "We do not collect your name, email address, or any hardware or account identifier, and we do not build profiles of individual people. App analytics does not store your IP address; website analytics processes aggregate visit metrics without cookies or cross-site tracking as described below.",
    ],
  },
  {
    heading: "Anonymous usage analytics",
    body: [
      "So we can see how many people use Aiden, which features they use, and when the app crashes, the desktop app sends a small set of anonymous events to PostHog, an analytics service, using its US data region. Analytics is on by default. Nothing is sent until the app has shown you a notice about it, during onboarding or the first time you open an updated version.",
      'Each install gets a random identifier that is not derived from your device, account, or name. Events record things such as the app opening, a message being sent, or a feature like web search, voice, or Bots being used, together with the app version, operating system version, chip type, and coarse labels such as which built-in provider or bundled model was used. A provider, model, or preset you set up yourself is reported only as "custom". Events never contain the content of what you type, read, or create.',
      "When the app crashes or hits an error, it sends the error type and a stack trace with personal paths, file names, secrets, email addresses, and links removed before anything leaves your computer.",
      "Aiden asks PostHog not to store IP addresses or derive location from them. The data is used only to understand usage and fix problems, and is kept under PostHog’s standard retention limits.",
      "The phone apps send no analytics events.",
    ],
  },
  {
    heading: "Turning analytics off",
    body: [
      "You can turn analytics off at any time in Settings. When you do, the app sends one final event recording only that analytics was turned off, stops sending, discards anything not yet sent, and deletes the random identifier from your computer. If you turn it back on later, a new identifier is created, so earlier data cannot be linked to you.",
      "Setting the DO_NOT_TRACK=1 or AIDEN_ANALYTICS=0 environment variable also turns analytics off. Development builds and builds you compile yourself never send analytics.",
    ],
  },
  {
    heading: "Local app data",
    body: [
      "Aiden stores chat history, settings, and workspace data locally on your computer. Provider API keys are stored on your device in the operating system's encrypted credential store, such as macOS Keychain, and are never sent to Aiden or copied into Aiden On The Go.",
      "Aiden On The Go stores its pairing credential in the iPhone or iPad Keychain. Unsent composer drafts and saved unconfirmed-send records stay in the protected private app container, are excluded from backups, and do not transfer to another phone through backup restore. It may keep device-local settings and bounded caches for paired-installation names, workspaces, chats, navigation, and last-known run status. App Intents use a limited App Group cache containing stable identifiers and display names; they do not receive the pairing credential or contact the network. You can remove a paired installation from the mobile app, revoke a device from Aiden Agent, or remove the app and its local data using normal iOS or iPadOS controls.",
      "You control the data you enter into Aiden and can remove local app data from your computer using the app or your operating system’s normal storage controls.",
    ],
  },
  {
    heading: "Mobile remote access",
    body: [
      "Remote Access is off by default in Aiden Agent. When you enable and pair Aiden On The Go, the mobile app connects directly to your desktop over your local network or a Tailscale connection you configure. Pairing uses a short-lived, one-use session and creates a revocable device credential. Aiden does not enable Tailscale Funnel or route this traffic through an Aiden-operated service.",
      "Chats, prompts, selected attachments, workspace operations, and approval decisions sent from Aiden On The Go go to the paired desktop. If a request uses an AI provider configured in Aiden Agent, the desktop may then send prompts, selected files, metadata, and responses to that provider or local model service under the provider's privacy policy, retention rules, and account settings.",
    ],
  },
  {
    heading: "iPhone and iPad permissions",
    body: [
      "Local Network: used only to discover or connect to an Aiden Agent installation on a network you choose.",
      "Camera: used when you choose to scan a pairing QR code. Camera frames are processed for pairing and are not uploaded to Aiden.",
      "Photos and Files: content is accessed only after you select it. Selected content is sent to the paired desktop and may be processed by the AI provider you chose for the request.",
      "Microphone and Speech Recognition: requested only when you start dictation. In On this device mode, the app uses the platform speech API. In Paired desktop mode, it sends a bounded microphone recording through the authenticated, encrypted Aiden connection to the speech model selected on your desktop (Parakeet v3 by default); neither endpoint stores the recording. The text composer remains usable if recognition is unavailable or permission is denied.",
      "Notifications and Live Activities: used for device-local status. Live Activities contain bounded last-known run state, use no Aiden cloud push relay, and hide assistant response excerpts by default.",
    ],
  },
  {
    heading: "Bot image creation",
    body: [
      "Bots always include an Aiden semantic avatar that works without Apple Intelligence. On supported devices running a compatible iOS or iPadOS version, you may choose Create with Apple Intelligence to open Apple's system Image Playground. Apple controls image generation and may use Private Cloud Compute under Apple's privacy terms. Personalization from people or the Photos library is disabled by Aiden, and Aiden supplies only the Bot name and purpose visible in the editor as starting concepts.",
      "Aiden does not send Image Playground concepts, rejected candidates, or temporary file locations to Aiden's developer or to your paired desktop. Apple controls the system sheet and any Private Cloud Compute processing of the visible Bot name and purpose concepts. After you explicitly accept an image in Apple's sheet, Aiden copies it temporarily inside the app, removes metadata, center-crops and re-encodes it, and shows a preview. Only when you choose Use this image does Aiden send the normalized image directly to your paired desktop over the authenticated Remote Access connection. The desktop independently validates and stores its canonical copy. Temporary mobile candidates are deleted after use, cancellation, replacement, pairing changes, or editor dismissal. You can remove a generated Bot photo and return to the semantic avatar at any time.",
      "Opening a web link or displaying externally hosted transcript media can make a normal network request to that third-party host. Aiden credentials are not forwarded to the host; the host may receive ordinary request information such as the device's network address under its own policy.",
    ],
  },
  {
    heading: "Third-party AI providers",
    body: [
      "When you connect a provider such as OpenAI, Anthropic, Gemini, OpenRouter, Ollama, LM Studio, or another model service, requests are sent to that provider or local service so it can respond.",
      "Those providers may process prompts, files, metadata, and responses under their own privacy policies, data retention rules, and account settings. Review each provider before connecting it to Aiden.",
    ],
  },
  {
    heading: "Other connections the app makes",
    body: [
      "Apart from analytics, Aiden connects to other services only to do things you set up or ask for. It checks GitHub for app updates. Web search sends your search queries to the search provider you choose. Connectors, image generation, and model catalog updates contact the services you configure or the updates you request. Pairing a phone or another Mac connects your devices directly, over your local network or your own Tailscale network.",
      "Aiden Live, when you start a session, streams microphone audio to the Google Gemini Live service using your own Google credentials. Computer Use, an opt-in macOS beta, sends screenshots of the target app to the model you selected for that chat. If you connect a Bot to Telegram, messages you exchange with that Bot pass through Telegram under its own privacy policy.",
      "None of these connections send your data to Aiden, and each service handles requests under its own privacy policy.",
    ],
  },
  {
    heading: "Website hosting, analytics, and security",
    body: [
      "The Aiden website uses a self-hosted, cookie-free Umami analytics instance (umami.bitcreate.cloud) on chatwithaiden.com to measure aggregate site traffic. It collects page URL, page title, referrer, screen size, and browser language, and does not use cookies, advertising pixels, cross-site tracking, or behavioral profiling. Visit counts use anonymized session hashing rather than personal profiles. The script honors your browser’s Do Not Track (DNT) setting, and you can also opt out by enabling DNT or using a content blocker.",
      "Like most websites, our hosting provider may process basic technical logs needed to deliver pages, prevent abuse, and keep the site reliable. We do not use those logs to identify visitors or build profiles.",
      "No method of storage or transmission is perfectly secure, but Aiden is designed to reduce exposure by avoiding an Aiden cloud account, central chat sync, and cross-site tracking, and by keeping app and website analytics anonymous.",
    ],
  },
  {
    heading: "Children, changes, and contact",
    body: [
      "Aiden is not directed to children under 13. We do not knowingly collect personal information from children.",
      "We may update this policy as the app evolves. Material changes will be reflected by updating this page and the date above.",
      "Questions about privacy or support for Aiden Agent and Aiden On The Go can be sent to hey@sambitbiswas.com. Include the Aiden version, device model, and a description of the issue, but do not send provider API keys, pairing credentials, private prompts, or confidential files.",
    ],
  },
];

const termsSections: LegalSection[] = [
  {
    heading: "Acceptance of these terms",
    body: [
      "These Terms of Use govern your access to and use of Aiden, including the website, desktop app, headless server, mobile companion apps, documentation, and related materials. By using Aiden, you agree to these terms.",
      "If you do not agree, do not use Aiden.",
    ],
  },
  {
    heading: "What Aiden does",
    body: [
      "Aiden is a desktop app for Mac and Linux for working with AI models and providers you configure. It may support hosted model providers, local model services, router accounts, and app features that help you draft, ask, compare, or run tasks.",
      "Aiden does not operate the third-party AI models you connect. Provider availability, pricing, rate limits, safety systems, output quality, and data handling are controlled by those providers.",
    ],
  },
  {
    heading: "Your responsibilities",
    body: [
      "You are responsible for your prompts, files, chats, provider accounts, API keys, model selections, outputs, and how you use or share generated content.",
      "You agree not to use Aiden to violate laws, infringe rights, bypass provider rules, harm systems, transmit malware, or process information you do not have the right to use.",
    ],
  },
  {
    heading: "Third-party providers and costs",
    body: [
      "You are responsible for reviewing and complying with the terms, privacy policies, usage rules, and billing requirements of any third-party provider you connect to Aiden.",
      "Aiden is not responsible for provider charges, account suspensions, service outages, model changes, data retention, or other actions by third-party services.",
    ],
  },
  {
    heading: "No professional advice",
    body: [
      "AI output can be incomplete, inaccurate, outdated, or unsuitable for your situation. Aiden and connected models do not provide legal, medical, financial, security, or other professional advice.",
      "Verify important outputs before relying on them, especially for high-stakes decisions or production work.",
    ],
  },
  {
    heading: "Disclaimers and limitation of liability",
    body: [
      "Aiden is provided as-is and as-available, without warranties of any kind, whether express, implied, or statutory, including warranties of merchantability, fitness for a particular purpose, non-infringement, or uninterrupted operation.",
      "To the fullest extent permitted by law, Aiden and its maintainers will not be liable for indirect, incidental, special, consequential, exemplary, or punitive damages, or for lost profits, lost data, provider charges, business interruption, or reliance on AI output.",
    ],
  },
  {
    heading: "Changes and termination",
    body: [
      "Aiden may change, suspend, or discontinue features at any time. These terms may be updated as the app evolves, and the updated date on this page will reflect the latest version.",
      "You may stop using Aiden at any time. Sections that by their nature should survive, including disclaimers, responsibility for provider use, and limitation of liability, will survive termination.",
    ],
  },
];

const pageContent = {
  privacy: {
    eyebrow: "Privacy Policy",
    title: "Privacy Policy",
    intro:
      "Aiden is built to avoid collecting your information. Your chats and provider keys stay on your computer and with the services you choose. The app sends only anonymous usage and crash analytics, which you can turn off.",
    updated: PRIVACY_UPDATED,
    sections: privacySections,
  },
  terms: {
    eyebrow: "Terms of Use",
    title: "Terms of Use",
    intro:
      "These terms set expectations for using Aiden with your own providers, keys, prompts, files, and local app data.",
    updated: SITE_UPDATED,
    sections: termsSections,
  },
} as const;

export function LegalPage({ page }: { page: keyof typeof pageContent }) {
  const content = pageContent[page];

  return (
    <div className="legal-page">
      <a className="legal-back" href="/">
        Back to Aiden
      </a>
      <p className="legal-eyebrow">{content.eyebrow}</p>
      <h1>{content.title}</h1>
      <p className="legal-updated">Last updated: {formatDate(content.updated)}</p>
      <p className="legal-intro">{content.intro}</p>
      <div className="legal-actions">
        <a href={LINKS.privacy}>Privacy Policy</a>
        <a href={LINKS.terms}>Terms of Use</a>
      </div>
      <div className="legal-sections">
        {content.sections.map((section) => (
          <section key={section.heading}>
            <h2>{section.heading}</h2>
            {section.body.map((paragraph) => (
              <p key={paragraph}>{paragraph}</p>
            ))}
          </section>
        ))}
      </div>
    </div>
  );
}
