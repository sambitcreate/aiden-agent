import * as React from "react";

import { ExternalLink } from "lucide-react";

import {
  Button,
  Dialog,
  Field,
  Input,
  SettingsDisclosure,
  Text,
  toast,
  type DialogLayer,
} from "../ui";
import { providersApi } from "../../lib/ipc";
import {
  createProviderAuthSession,
  type PiAuthMethod,
  type ProviderAuthSession,
} from "../../lib/provider-auth-session";
import type { Provider, ProviderAuthEvent, ProviderAuthPrompt } from "../../lib/types";
import { harnessSignInHint, isAcpHarnessProvider } from "../../shared/acp-harness";
import { HarnessRuntimeSection, useHarnessStatus } from "./harness-runtime-section";
import { ProviderModelVisibility } from "./provider-model-visibility";
import { ProviderConnectorKeySharing } from "./provider-connector-key-sharing";

import { useAppCapabilities } from "../../lib/app-capabilities";
import { localComputerNoun } from "../../shared/computer-noun";
interface BuiltinProviderEditorProps {
  provider: Provider;
  open: boolean;
  onOpenChange: (open: boolean) => void;
  onSaved: () => void | Promise<void>;
  /** Voice-only setup needs a credential but does not require a chat catalog. */
  returnFocus?: () => HTMLElement | null;
  method?: PiAuthMethod;
  requireChatModel?: boolean;
  layer?: DialogLayer;
}

function eventCopy(event: ProviderAuthEvent): string {
  if (event.type === "device_code")
    return `Use code ${event.userCode} in the browser that just opened.`;
  if (event.type === "auth_url") return event.instructions ?? "Continue setup in your browser.";
  if (event.type === "browser_open_failed") return event.message;
  return event.message;
}

/**
 * Setup UI for every interactive Pi auth method. Pi prompts for the complete
 * credential shape, so providers such as Cloudflare can request account and
 * gateway IDs without Aiden inventing provider-specific config fields.
 */
export function BuiltinProviderEditor({
  provider,
  open,
  onOpenChange,
  onSaved,
  returnFocus,
  method: chosenMethod,
  requireChatModel = true,
  layer,
}: BuiltinProviderEditorProps) {
  const { platform } = useAppCapabilities();
  const sessionRef = React.useRef<ProviderAuthSession | null>(null);
  const mountedRef = React.useRef(true);
  const openRef = React.useRef(open);
  const [prompt, setPrompt] = React.useState<ProviderAuthPrompt | null>(null);
  const [value, setValue] = React.useState("");
  const [message, setMessage] = React.useState<string | null>(null);
  const [starting, setStarting] = React.useState(false);
  const [responding, setResponding] = React.useState(false);
  const [authLink, setAuthLink] = React.useState<string | null>(null);
  const harness = isAcpHarnessProvider(provider.id);
  const harnessState = useHarnessStatus(harness ? provider.id : undefined);
  const harnessStatus = harnessState.status;
  // Agent-backed providers sign in through their runtime, so it must exist first.
  const harnessReady = !harness || harnessStatus?.runtime.status === "installed";
  const signInHint = harness ? harnessSignInHint(harnessStatus?.runtime) : undefined;
  const interactiveMethods = (provider.authMethods ?? []).filter(
    (method): method is { type: PiAuthMethod; label: string; canLogin: true } =>
      method.canLogin && (!chosenMethod || method.type === chosenMethod),
  );

  const releaseSession = React.useCallback(() => {
    const session = sessionRef.current;
    sessionRef.current = null;
    if (!session?.isActive()) return;
    void session
      .cancel()
      .then((result) => {
        if (result.cancelled) session.dispose();
      })
      .catch(() => session.dispose());
  }, []);

  React.useEffect(() => {
    mountedRef.current = true;
    return () => {
      mountedRef.current = false;
    };
  }, []);

  React.useLayoutEffect(() => {
    openRef.current = open;
  }, [open]);

  React.useEffect(() => {
    if (!open) {
      releaseSession();
      setPrompt(null);
      setValue("");
      setMessage(null);
      setStarting(false);
      setResponding(false);
      setAuthLink(null);
    }
  }, [open, provider.id, releaseSession]);

  React.useEffect(() => releaseSession, [releaseSession]);

  const close = (nextOpen: boolean) => {
    if (!nextOpen) releaseSession();
    onOpenChange(nextOpen);
  };

  const start = async (authType: PiAuthMethod) => {
    releaseSession();
    setPrompt(null);
    setValue("");
    setMessage("Starting native provider setup…");
    setStarting(true);
    try {
      const session = createProviderAuthSession(providersApi, provider.id, authType, {
        onPrompt: (nextPrompt) => {
          // A pasted redirect is a fallback for an open sign-in page; keep its link.
          if (nextPrompt.type !== "manual_code") setAuthLink(null);
          setPrompt(nextPrompt);
          setValue("");
          setMessage(null);
          setStarting(false);
        },
        onEvent: (event) => {
          if (event.type === "auth_url" || event.type === "browser_open_failed") {
            setAuthLink(event.url);
          } else if (event.type === "device_code") {
            setAuthLink(event.verificationUri);
          }
          setMessage(eventCopy(event));
          setStarting(false);
        },
        onDone: async (event) => {
          sessionRef.current = null;
          if (event.cancelled) return;
          if (mountedRef.current && openRef.current) {
            setPrompt(null);
            setStarting(false);
          }
          try {
            const providers = await providersApi.list();
            const refreshed = providers.find((item) => item.id === provider.id);
            if (!refreshed?.hasKey || (requireChatModel && refreshed.models.length === 0)) {
              if (mountedRef.current && openRef.current) {
                setMessage(
                  `${provider.label} is configured, but no usable chat model is available yet.`,
                );
              }
              return;
            }
            // A cancellation request can race the provider's irreversible
            // credential commit. Reconcile the parent/cache even if this
            // editor closed while the session reported `finishing`.
            await onSaved();
            if (mountedRef.current && openRef.current) {
              if (event.warning) toast.warning(event.warning);
              else toast.success(`${provider.label} is configured.`);
              onOpenChange(false);
            }
          } catch (error) {
            if (mountedRef.current && openRef.current) {
              setMessage(
                error instanceof Error
                  ? error.message
                  : "Setup completed, but provider readiness could not be checked.",
              );
            }
          }
        },
        onError: (error) => {
          sessionRef.current = null;
          if (!mountedRef.current || !openRef.current) return;
          setPrompt(null);
          setStarting(false);
          toast.error(error.message);
        },
      });
      sessionRef.current = session;
      await session.start();
    } catch (error) {
      sessionRef.current?.dispose();
      sessionRef.current = null;
      setStarting(false);
      setMessage(
        error instanceof Error ? error.message : `Couldn't start ${provider.label} setup.`,
      );
    }
  };

  const respond = async (response: string) => {
    if (!prompt || !sessionRef.current?.isCurrentPrompt(prompt.promptId)) return;
    setResponding(true);
    try {
      await sessionRef.current.respond(prompt.promptId, response);
      setPrompt(null);
      setValue("");
      setMessage("Continuing native provider setup…");
    } catch (error) {
      setMessage(error instanceof Error ? error.message : "Couldn't continue provider setup.");
    } finally {
      setResponding(false);
    }
  };

  const needsValue = prompt && prompt.type !== "select";
  return (
    <Dialog
      open={open}
      returnFocus={returnFocus}
      onOpenChange={close}
      layer={layer}
      title={`Set up ${provider.label}`}
      description={
        harness
          ? `${provider.label} runs ${harnessStatus?.publisher ? `${harnessStatus.publisher}'s` : "its own"} agent on this ${localComputerNoun(platform)}. It follows each folder's permission setting: in Ask, its changes and commands wait for your approval.`
          : "Pi owns this provider's endpoint, models, credentials, and request transport."
      }
      confirmLabel={
        chosenMethod === "api_key" && prompt?.type === "secret" ? "Save key" : "Continue"
      }
      confirmHidden={!needsValue}
      confirmDisabled={responding || !value.trim()}
      confirmDisabledReason={
        !responding && !value.trim()
          ? chosenMethod === "api_key" && prompt?.type === "secret"
            ? "Enter an API key to save."
            : "Enter a value to continue."
          : undefined
      }
      busy={responding}
      submitOnEnter
      onConfirm={() => respond(value)}
    >
      <div className="grid gap-4">
        {harness ? (
          <HarnessRuntimeSection
            providerId={provider.id}
            label={provider.label}
            status={harnessStatus}
            loadError={harnessState.error}
            onRetry={harnessState.retry}
          />
        ) : null}
        {prompt?.type === "select" ? (
          <div className="grid gap-2" aria-label={prompt.message}>
            <Text variant="small" color="secondary">
              {prompt.message}
            </Text>
            {prompt.options?.map((option) => (
              <Button
                key={option.id}
                variant="muted"
                className="h-auto justify-start px-3 py-2 text-left"
                disabled={responding}
                onClick={() => void respond(option.id)}
              >
                <span className="flex flex-col items-start gap-0.5">
                  <span>{option.label}</span>
                  {option.description ? (
                    <span className="text-small font-normal text-tertiary">
                      {option.description}
                    </span>
                  ) : null}
                </span>
              </Button>
            ))}
          </div>
        ) : prompt ? (
          <Field label={prompt.message}>
            <Input
              autoFocus
              type={prompt.type === "secret" ? "password" : "text"}
              value={value}
              onChange={(event) => setValue(event.target.value)}
              placeholder={prompt.placeholder}
            />
          </Field>
        ) : interactiveMethods.length > 0 ? (
          <div className="grid gap-2">
            <Text variant="small" color="secondary">
              {chosenMethod === "oauth" && provider.id === "openai"
                ? "OpenAI sign-in shares a random installation identifier with OpenAI. Your chats and workspace details are excluded."
                : chosenMethod === "api_key"
                  ? "Your provider bills API usage."
                  : "Choose how to connect this provider."}
            </Text>
            {interactiveMethods.map((method) => (
              <Button
                key={method.type}
                variant="muted"
                disabled={starting || !harnessReady}
                onClick={() => void start(method.type)}
              >
                {method.label}
              </Button>
            ))}
            {signInHint ? (
              <Text variant="small" color="tertiary">
                {signInHint}
              </Text>
            ) : null}
          </div>
        ) : (
          <Text variant="small" color="secondary">
            This provider uses credentials Aiden discovers from your system or environment; there is
            no endpoint or manual credential configuration.
          </Text>
        )}
        {message ? (
          <Text variant="small" color="tertiary" aria-live="polite">
            {message}
          </Text>
        ) : null}
        {authLink ? (
          <Button asChild variant="filled" size="small" className="justify-self-start">
            <a
              href={authLink}
              target="_blank"
              rel="noopener noreferrer"
              data-link-target="external"
            >
              Open sign-in page <ExternalLink className="size-3.5" />
            </a>
          </Button>
        ) : null}
        {requireChatModel && (
          <SettingsDisclosure
            title="Advanced"
            summary="Key sharing and model visibility"
            className="mb-0"
          >
            <div className="px-4 py-3">
              <ProviderConnectorKeySharing provider={provider} />
              <ProviderModelVisibility provider={provider} />
            </div>
          </SettingsDisclosure>
        )}
        {requireChatModel ? (
          <Text variant="small" color="tertiary">
            {provider.models.length} model
            {provider.models.length === 1 ? " is" : "s are"} currently available.
          </Text>
        ) : (
          <Text variant="small" color="tertiary">
            This setup stores the credential for Gemini voice. Chat-model access follows the choice
            you made in the previous step.
          </Text>
        )}
      </div>
    </Dialog>
  );
}
