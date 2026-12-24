import { useNavigate } from "@tanstack/react-router";
import { useQuery } from "@tanstack/react-query";
import { getCurrentWindow } from "@tauri-apps/api/window";
import { ArrowLeft, ArrowRight, Mail } from "lucide-react";
import { useEffect, useEffectEvent, useRef, useState } from "react";
import { autoOpen, completedSetup, type CompletedSetup } from "@/app/session";
import { OwcLogo } from "@/components/brand/owc-logo";
import { Button } from "@/components/ui/button";
import { Input } from "@/components/ui/input";
import { ContributionReview, confirmedLimits } from "@/features/network/contribution";
import { InviteSomeone, Invitations } from "@/features/network/invitations";
import { BrowserSandboxBanner } from "@/features/peer/browser-sandbox";
import { replacingPeer, useChangeConnection } from "@/features/network/queries";
import { control, type Limits, type NetworkStatus, type Replaces, type SetupInput, type SetupReview } from "@/lib/control";
import { amount, count } from "@/lib/text";

export function SetupPage({ children }: { children: React.ReactNode }) {
  return (
    <main className="flex h-screen flex-col bg-background text-sm text-foreground">
      <div data-tauri-drag-region className="flex h-10 shrink-0 items-center px-3 mac:pl-24">
        <OwcLogo className="pointer-events-none h-3.5 w-auto" />
      </div>
      <div className="min-h-0 flex-1 overflow-y-auto pt-[clamp(1rem,20vh-4rem,9rem)]">
        <SetupColumn>{children}</SetupColumn>
      </div>
    </main>
  );
}

export function SetupColumn({ children }: { children: React.ReactNode }) {
  return (
    <div className="mx-auto w-full max-w-lg min-w-0 space-y-4 px-6 pt-1 pb-10 text-sm wrap-anywhere" aria-live="polite">
      {children}
    </div>
  );
}

export function Heading({ children }: { children: React.ReactNode }) {
  return <h1 className="text-2xl font-semibold tracking-tight text-balance">{children}</h1>;
}

export function SetupFlow({
  page,
  generation,
  leave,
  startOwn,
  initialName = "",
  addComputer,
  children,
}: {
  page: "join" | "create";
  generation: number;
  leave?: () => void;
  startOwn?: () => void;
  initialName?: string;
  addComputer?: boolean;
  children: React.ReactNode;
}) {
  const [name, setName] = useState(initialName);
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
  const change = useChangeConnection(replacingPeer);
  const busy = checking || change.isPending;
  function back() {
    if (!review) leave?.();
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
      completedSetup.set({ generation: choices.generation, action: review.action, addComputer });
      return choices;
    });
  }
  return (
    <fieldset disabled={busy} className="min-w-0 space-y-4">
      {(review || leave) && (
        <Button className="-ml-2" size="sm" variant="ghost" onClick={back}>
          <ArrowLeft />
          Back
        </Button>
      )}
      {review ? (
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
              Your captures and saved views will move into {review.name}, where other peers may store them. Crawl
              history won’t transfer.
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
          <Button className="w-full" size="lg" variant={review.replaces ? "destructive" : "outline"} onClick={start}>
            {change.isPending
              ? "Starting peer…"
              : `${review.replaces ? "Delete and " : ""}${review.action === "create" || review.action === "promote" ? "start network" : "join network"}`.replace(/^./, (c) => c.toUpperCase())}
            <ArrowRight />
          </Button>
        </>
      ) : page === "create" ? (
        <>
          {children}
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
            <Button className="w-full" variant="outline" disabled={!name.trim()}>
              Review network
              <ArrowRight />
            </Button>
          </form>
        </>
      ) : (
        <>
          {children}
          <p className="text-muted-foreground">
            You need an invitation from someone in the network, or from your other computer.
          </p>
          <InvitationInput busy={busy} inspect={inspect} fail={setError} />
          {startOwn && (
            <Button variant="link" className="h-auto px-0" onClick={startOwn}>
              Start your own network
            </Button>
          )}
        </>
      )}
      {checking && <p role="status">Checking setup…</p>}
      {((error && page !== "create") || change.error) && (
        <p role="alert" className="text-destructive-foreground select-text">
          {error || String(change.error)}
        </p>
      )}
    </fieldset>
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
  const own = useRef<HTMLInputElement>(null);
  const accept = useEffectEvent((source: SetupInput["source"]) => {
    if (!busy) void inspect(source);
  });
  useEffect(() => {
    function paste(event: ClipboardEvent) {
      const field = (event.target as Element | null)?.closest?.("input, textarea, [contenteditable]");
      if (field && field !== own.current) return;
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
        ref={own}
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
        <Button type="button" variant="outline" onClick={() => void pasteFromClipboard()}>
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
  addComputer,
  done,
}: {
  status: NetworkStatus;
  action: CompletedSetup["action"];
  addComputer?: boolean;
  done: () => void;
}) {
  const navigate = useNavigate();
  const waiting = !Object.keys(status.peer!.neighbours).length;
  const created = action === "create" || action === "promote";
  const browser = status.peer?.browser;
  return (
    <SetupPage>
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
      <Invitations
        status={status}
        newFleet={action === "network" || action === "create" || action === "promote"}
        adding={addComputer}
      />
      <div className="mt-3 flex flex-col gap-2">
        <Button
          className="w-full"
          size="lg"
          variant="outline"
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
          variant="ghost"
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

export function RemoteSolo({ ssh }: { ssh: string }) {
  return (
    <p className="m-auto max-w-md p-6 text-center text-[13px] text-muted-foreground">
      {ssh} isn’t in a network yet. Run <code>owc join</code> or <code>owc network create</code> there.
    </p>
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
      {replaces.kind === "peer" && <p>If you haven’t yet, go back and save its fleet secret from My fleet.</p>}
      <p>
        {replaces.archiveFolder
          ? `Its captures are ${count(replaces.archiveFiles, "standard WARC file")} (${amount("disk_bytes", replaces.archiveBytes)}) in ${replaces.archiveFolder}. Copy them first if you want to keep them.`
          : "It holds no captures."}
      </p>
    </div>
  );
}

export function DeletePeer({ generation, close }: { generation: number; close: () => void }) {
  const change = useChangeConnection(replacingPeer);
  const review = useQuery({
    queryKey: ["review-delete", generation],
    queryFn: control.reviewDelete,
    networkMode: "always",
    retry: false,
    gcTime: 0,
  });
  const found = review.data;
  const error = change.error ?? review.error;
  return (
    <>
      {review.isFetching ? (
        <p role="status">Looking for a peer…</p>
      ) : found ? (
        <Replacing replaces={found} />
      ) : (
        !error && <p>No peer found on this computer.</p>
      )}
      {error && (
        <p role="alert" className="text-destructive-foreground select-text">
          {String(error)}
        </p>
      )}
      <div className="flex gap-2">
        {found && !review.isFetching && (
          <Button
            variant="destructive"
            disabled={change.isPending}
            onClick={() =>
              change.mutate(async () => {
                const choices = await control.deletePeer(found.fingerprint, generation);
                autoOpen.set(false);
                return choices;
              })
            }
          >
            {change.isPending ? "Deleting…" : "Delete peer"}
          </Button>
        )}
        <Button variant="outline" disabled={change.isPending} onClick={close}>
          Cancel
        </Button>
      </div>
    </>
  );
}
