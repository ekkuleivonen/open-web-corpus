import { useNavigate } from "@tanstack/react-router";
import { getCurrentWindow } from "@tauri-apps/api/window";
import { ArrowLeft, ArrowRight, Check, Laptop, Mail, Plus, Server } from "lucide-react";
import { useEffect, useEffectEvent, useRef, useState } from "react";
import { OwcLogo } from "@/components/brand/owc-logo";
import { Button } from "@/components/ui/button";
import { Input } from "@/components/ui/input";
import { ContributionReview, confirmedLimits } from "@/features/network/contribution";
import { InviteSomeone, Invitations } from "@/features/network/invitations";
import { BrowserSandboxBanner } from "@/features/peer/browser-sandbox";
import { useChangeConnection } from "@/features/network/queries";
import { control, type Limits, type NetworkStatus, type Replaces, type SetupInput, type SetupReview } from "@/lib/control";
import { amount, count } from "@/lib/text";

export type Completion = { generation: number; action: SetupReview["action"] };

type Props = {
  generation: number;
  connect: () => void;
  saved: number;
  remote: () => void;
  finish: (done: Completion) => void;
  initialPage?: "welcome" | "join" | "create";
  solo?: boolean;
  cancel?: () => void;
};

function SetupPage({ step, busy, children }: { step: number; busy?: boolean; children: React.ReactNode }) {
  return (
    <main className="flex h-screen flex-col bg-background text-sm text-foreground">
      <div data-tauri-drag-region className="flex h-16 shrink-0 items-center px-5 mac:pl-23">
        <OwcLogo className="pointer-events-none h-4 w-auto" />
      </div>
      <div className="mx-auto w-full max-w-lg shrink-0 px-6 pt-[clamp(1rem,25vh-8rem,8rem)] pb-6">
        <Steps step={step} />
      </div>
      <div className="min-h-0 flex-1 overflow-y-auto">
        <fieldset disabled={busy} className="mx-auto w-full max-w-lg min-w-0 space-y-4 px-6 pt-1 pb-10 wrap-anywhere" aria-live="polite">
          {children}
        </fieldset>
      </div>
    </main>
  );
}

function Steps({ step }: { step: number }) {
  return (
    <ol className="flex items-center gap-3 text-xs text-muted-foreground">
      {["Welcome", "Network", "Finish"].map((label, index) => (
        <li
          key={label}
          aria-current={step === index ? "step" : undefined}
          className="flex items-center gap-2 not-last:flex-1 not-last:after:h-px not-last:after:flex-1 not-last:after:bg-border aria-[current=step]:font-semibold aria-[current=step]:text-foreground"
        >
          <span
            className={`grid size-5 place-items-center rounded-full text-[11px] ${index <= step ? "bg-primary text-primary-foreground" : "border"}`}
          >
            {index < step ? <Check className="size-3" /> : index + 1}
          </span>
          {label}
        </li>
      ))}
    </ol>
  );
}

function Heading({ children }: { children: React.ReactNode }) {
  return <h1 className="text-2xl font-semibold tracking-tight text-balance">{children}</h1>;
}

export function Setup({ generation, connect, finish, remote, saved, initialPage = "welcome", solo = false, cancel }: Props) {
  const [page, setPage] = useState<"welcome" | "join" | "create">(initialPage);
  const [name, setName] = useState("");
  const [review, setReview] = useState<SetupReview | null>(null);
  const [limits, setLimits] = useState<Limits>({});
  const [checking, setChecking] = useState(false);
  const [error, setError] = useState("");
  const input = useRef<SetupInput | null>(null);
  useEffect(
    () => () => {
      input.current = null;
    },
    [],
  );
  const change = useChangeConnection();
  const busy = checking || change.isPending;
  function back() {
    if (!review) {
      setPage("welcome");
      setLimits({});
    }
    input.current = null;
    setReview(null);
    setError("");
    change.reset();
  }
  async function inspect(source?: SetupInput["source"], recover = false) {
    if (busy) return;
    setChecking(true);
    setError("");
    try {
      let recovery: string | undefined;
      if (recover) {
        const path = await control.chooseSetupFile(true);
        if (!path) return;
        recovery = path;
      } else if (!source) {
        const file = await control.chooseSetupFile(false);
        if (!file) return;
        source = { file };
      }
      if (!source) return;
      const next: SetupInput = { source, recovery };
      const result = await control.reviewSetup(next);
      if (recover && result.action !== "recover")
        throw Error("Choose a network invitation to recover your fleet.");
      input.current = next;
      setReview(result);
    } catch (reason) {
      if (recover) back();
      setError(String(reason));
    } finally {
      setChecking(false);
    }
  }
  function start() {
    if (!review || !input.current || busy) return;
    setError("");
    change.mutate(async () => {
      if (!input.current) throw Error("Setup cancelled.");
      const choices = await control.finishSetup(
        input.current,
        review.fingerprint,
        confirmedLimits(limits, review.recommended),
        review.replaces != null,
        generation,
      );
      input.current = null;
      finish({ generation: choices.generation, action: review.action });
      return choices;
    });
  }
  return (
    <SetupPage step={page === "welcome" ? 0 : 1} busy={busy}>
      {page !== "welcome" ? (
        <Button className="-ml-2" size="sm" variant="ghost" onClick={back}>
          <ArrowLeft />
          Back
        </Button>
      ) : cancel ? (
        <Button className="-ml-2" size="sm" variant="ghost" onClick={cancel}>
          <ArrowLeft />
          Back to workspace
        </Button>
      ) : null}
      {page === "welcome" ? (
        solo ? (
          <>
            <Heading>Start or join a network</Heading>
            <p className="text-base text-muted-foreground">
              Choose whether to start your own network with what you’ve captured here, or join someone else’s.
            </p>
            <div className="mt-6 grid gap-3">
              <Button className="h-auto justify-start px-4 py-3 text-left text-sm" onClick={() => setPage("create")}>
                <Plus className="shrink-0" />
                <span className="min-w-0">
                  <span className="block font-medium">Start your own network</span>
                  <span className="block text-xs font-normal text-primary-foreground/75">
                    Name your network and keep everything you’ve captured here
                  </span>
                </span>
                <ArrowRight className="ml-auto! shrink-0" />
              </Button>
              <Button
                className="h-auto justify-start px-4 py-3 text-left text-sm"
                variant="outline"
                onClick={() => setPage("join")}
              >
                <Mail className="shrink-0" />
                <span className="min-w-0">
                  <span className="block font-medium">Join a network</span>
                  <span className="block text-xs font-normal text-muted-foreground">
                    Use an invitation — your captures and views move over automatically
                  </span>
                </span>
                <ArrowRight className="ml-auto! shrink-0" />
              </Button>
              <Button variant="outline" className="h-auto justify-start px-4 py-3 text-left text-sm" onClick={connect}>
                <Laptop className="shrink-0" />
                <span className="min-w-0">
                  <span className="block font-medium">Connect to an existing peer</span>
                  <span className="block text-xs font-normal text-muted-foreground">Open a local or SSH peer already set up</span>
                </span>
              </Button>
            </div>
          </>
        ) : (
          <>
            <Heading>Welcome to Open Web Corpus</Heading>
            <p className="text-base text-muted-foreground">
              Collect public pages together and explore how they change over time.
            </p>
            <div className="mt-6 grid gap-3">
              <Button className="h-auto justify-start px-4 py-3 text-left text-sm" onClick={() => setPage("join")}>
                <Mail className="shrink-0" />
                <span className="min-w-0">
                  <span className="block font-medium">Join a network</span>
                  <span className="block text-xs font-normal text-primary-foreground/75">Use an invitation from someone or another computer</span>
                </span>
                <ArrowRight className="ml-auto! shrink-0" />
              </Button>
              <Button
                className="h-auto justify-start px-4 py-3 text-left text-sm"
                variant="outline"
                onClick={() => setPage("create")}
              >
                <Plus className="shrink-0" />
                <span className="min-w-0">
                  <span className="block font-medium">Start a new network</span>
                  <span className="block text-xs font-normal text-muted-foreground">Create a new collection on this computer</span>
                </span>
              </Button>
              <Button variant="outline" className="h-auto justify-start px-4 py-3 text-left text-sm" onClick={connect}>
                <Laptop className="shrink-0" />
                <span className="min-w-0">
                  <span className="block font-medium">Connect to an existing peer</span>
                  <span className="block text-xs font-normal text-muted-foreground">Open a local or SSH peer already set up</span>
                </span>
              </Button>
              {saved > 0 && (
                <Button variant="link" onClick={connect}>
                  Saved connections ({saved})
                </Button>
              )}
            </div>
          </>
        )
      ) : review ? (
        <>
          <Heading>
            {review.action === "create" || review.action === "promote" ? "Start" : "Join"} {review.name}?
          </Heading>
          <p>
            {review.action === "promote"
              ? "This starts your own network and fleet using your captures, crawls and saved views."
              : review.action === "fleet"
                ? "This computer will join the sender’s fleet. Only do this on your own computers. Clear the clipboard or delete any saved copies of the fleet invitation after joining."
                : review.action === "recover"
                  ? "You’ll recover your fleet with a new peer ID. This won’t restore lost files."
                  : "This computer will start your own new fleet."}
          </p>
          {review.migratesSolo && (
            <div className="rounded-lg border bg-muted/30 p-3 text-sm text-muted-foreground">
              Your captures and saved views will move into {review.name} automatically. Crawl history won’t transfer.
            </div>
          )}
          {review.action === "network" && (
            <Button
              variant="link"
              className="h-auto px-0"
              onClick={() => void inspect(input.current?.source, true)}
            >
              Recover your fleet…
            </Button>
          )}
          {review.replaces && <Replacing replaces={review.replaces} />}
          <ContributionReview
            name={review.name}
            recommended={review.recommended}
            limits={limits}
            save={setLimits}
          />
          <Button className="w-full" size="lg" variant={review.replaces ? "destructive" : "default"} onClick={start}>
            {change.isPending
              ? "Starting peer…"
              : `${review.replaces ? "Delete and " : ""}${review.action === "create" || review.action === "promote" ? "start network" : "join network"}`.replace(/^./, (c) => c.toUpperCase())}
            <ArrowRight />
          </Button>
        </>
      ) : page === "create" ? (
        <>
          <Heading>Start a new network</Heading>
          <form
            className="space-y-4"
            onSubmit={(e) => {
              e.preventDefault();
              void inspect({ create: name.trim() });
            }}
          >
            <label className="block space-y-1.5 font-medium">
              Network name
              <Input
                autoFocus
                required
                autoComplete="off"
                value={name}
                onChange={(e) => setName(e.target.value)}
              />
            </label>
            <p className="text-xs text-muted-foreground">People you invite will see this name.</p>
            {error && <p role="alert" className="text-destructive-foreground select-text">{error}</p>}
            <Button className="w-full" disabled={!name.trim()}>
              Review network
              <ArrowRight />
            </Button>
          </form>
          <Button variant="outline" className="w-full" onClick={remote}>
            <Server />
            Start a new network on a remote computer
          </Button>
        </>
      ) : (
        <>
          <Heading>Join a network</Heading>
          <p className="text-muted-foreground">
            Use an invitation to see which network and fleet you’ll join before you confirm.
          </p>
          <InvitationInput busy={busy} inspect={inspect} fail={setError} />
        </>
      )}
      {checking && <p role="status">Checking setup…</p>}
      {((error && page !== "create") || change.error) && (
        <p role="alert" className="text-destructive-foreground select-text">
          {error || String(change.error)}
        </p>
      )}
      {change.error && (
        <Button variant="outline" onClick={connect}>
          Check for an existing peer
        </Button>
      )}
    </SetupPage>
  );
}

function InvitationInput({
  busy,
  inspect,
  fail,
}: {
  busy: boolean;
  inspect: (source?: SetupInput["source"]) => Promise<void>;
  fail: (message: string) => void;
}) {
  const accept = useEffectEvent((source: SetupInput["source"]) => {
    if (!busy) void inspect(source);
  });
  useEffect(() => {
    function paste(event: ClipboardEvent) {
      const text = event.clipboardData?.getData("text/plain");
      event.preventDefault();
      if (text) accept({ paste: text });
    }
    document.addEventListener("paste", paste);
    let active = true;
    const stop = getCurrentWindow()
      .onDragDropEvent(({ payload }) => {
        if (!active || payload.type !== "drop") return;
        if (payload.paths.length === 1) accept({ file: payload.paths[0] });
        else fail("Drop one invitation at a time.");
      })
      .catch(() => {
        if (active) fail("Could not enable file drops. Paste or open the invitation instead.");
      });
    return () => {
      active = false;
      document.removeEventListener("paste", paste);
      void stop.then((unlisten) => unlisten?.());
    };
  }, [fail]);
  async function pasteFromClipboard() {
    if (busy) return;
    try {
      const text = await navigator.clipboard.readText();
      if (!text.trim()) {
        fail("Clipboard is empty.");
        return;
      }
      await inspect({ paste: text });
    } catch {
      fail("Paste with Ctrl+V / Cmd+V or open the invitation file.");
    }
  }
  return (
    <div className="grid justify-items-center gap-3 rounded-xl border border-dashed border-input bg-muted/30 p-6">
      <Mail className="size-6 text-primary" />
      <Input
        autoFocus
        type="password"
        autoComplete="off"
        aria-label="Paste invitation"
        placeholder={busy ? "Reading invitation…" : "Paste your invitation or drop a file here"}
        className="text-center"
        value=""
        onChange={() => fail("Paste the entire invitation at once or open it as a file.")}
      />
      <div className="flex flex-wrap justify-center gap-2">
        <Button type="button" onClick={() => void pasteFromClipboard()}>
          Paste invitation
        </Button>
        <Button type="button" variant="outline" onClick={() => void inspect()}>
          Open invitation…
        </Button>
      </div>
    </div>
  );
}

export function Finish({
  status,
  action,
  done,
}: {
  status: NetworkStatus;
  action: Completion["action"];
  done: () => void;
}) {
  const navigate = useNavigate();
  const waiting = !Object.keys(status.peer!.neighbours).length;
  const created = action === "create" || action === "promote";
  const browser = status.peer?.browser;
  return (
    <SetupPage step={2}>
      <Heading>{status.network}</Heading>
      <p className="font-medium" role="status">
        {waiting ? (created ? "Network created" : "Looking for other peers") : "Connected to other peers"}
      </p>
      <p className="text-muted-foreground">
        This computer is set up. {waiting && !created && "OWC will keep looking. You don’t need to join again."}
      </p>
      <BrowserSandboxBanner browser={browser} generation={status.generation} variant="card" />
      {browser && !browser.page && !browser.sandboxBlocked && (
        <p
          role={browser.problem ? "alert" : "status"}
          className={`text-xs ${browser.problem ? "text-warning-foreground" : "text-muted-foreground"}`}
        >
          {browser.problem
            ? `Browser not ready: ${browser.problem}`
            : "Getting headless browser ready in the background…"}
        </p>
      )}
      <InviteSomeone />
      <Invitations status={status} newFleet={action === "network" || action === "create" || action === "promote"} />
      <div className="mt-3 flex flex-col gap-2">
        <Button
          className="w-full"
          size="lg"
          onClick={() => {
            void navigate({ to: "/browse" });
            done();
          }}
        >
          Open workspace
          <ArrowRight />
        </Button>
        <Button
          className="w-full"
          variant="outline"
          onClick={() => {
            void navigate({ to: "/network" });
            done();
          }}
        >
          Open Network
        </Button>
      </div>
    </SetupPage>
  );
}

export function Replacing({ replaces }: { replaces: Replaces }) {
  return (
    <div role="alert" className="space-y-2 rounded-lg border border-destructive/35 p-3 text-sm select-text">
      <p className="font-medium text-destructive-foreground">
        {replaces.kind === "peer"
          ? `This computer’s peer is in ${replaces.network}. Continuing deletes it and leaves ${replaces.network}.`
          : replaces.kind === "older"
            ? "This computer has data from an older OWC version that this build can’t use. Continuing deletes it."
            : "This computer has a peer this build can’t read. It is damaged or from an older build. Continuing deletes it."}
      </p>
      {replaces.peerId && <p className="font-mono text-xs break-all">{replaces.peerId}</p>}
      {replaces.olderFolder && replaces.kind !== "older" && (
        <p>This also deletes the data from an older OWC version in {replaces.olderFolder}.</p>
      )}
      {replaces.kind === "peer" && <p>If you haven’t yet, go back, connect to it and save its fleet secret from My fleet.</p>}
      <p>
        {replaces.archiveFolder
          ? `Its captures are ${count(replaces.archiveFiles, "standard WARC file")} (${amount("disk_bytes", replaces.archiveBytes)}) in ${replaces.archiveFolder}. Copy them first if you want to keep them.`
          : "It holds no captures."}
      </p>
    </div>
  );
}
