import { cn } from "cn";
import { useQuery } from "@tanstack/react-query";
import { getCurrentWindow } from "@tauri-apps/api/window";
import { ArrowLeft, Mail } from "lucide-react";
import { type ReactNode, useEffect, useEffectEvent, useRef, useState } from "react";
import { autoOpen } from "@/app/session";
import { OwcLogo } from "@/components/brand/owc-logo";
import { LoadingTiles } from "@/components/loading-progress";
import { Button } from "@/components/ui/button";
import { Input } from "@/components/ui/input";
import { Row } from "@/features/computers/parts";
import { useComputers } from "@/features/computers/list";
import { confirmedLimits } from "@/features/network/contribution";
import { replacingPeer, useChangeConnection } from "@/features/network/queries";
import { control, type DeleteReview, type SetupInput, type SetupReview } from "@/lib/control";
import { amount, count } from "@/lib/text";
import { handoverProblem, handoverProgress, useStep } from "@/features/computers/steps";

function Page({ className, children }: { className: string; children: ReactNode }) {
  return (
    <main className="flex h-screen flex-col bg-background text-sm text-foreground">
      <div data-tauri-drag-region className="flex h-10 shrink-0 items-center px-3 mac:pl-24">
        <OwcLogo className="pointer-events-none h-3.5 w-auto" />
      </div>
      <div className={cn("min-h-0 flex-1 overflow-y-auto", className)}>{children}</div>
    </main>
  );
}

export function SetupPage({ children }: { children: ReactNode }) {
  return (
    <Page className="pt-[clamp(1rem,20vh-4rem,9rem)]">
      <SetupColumn>{children}</SetupColumn>
    </Page>
  );
}

export function MessagePage({ children }: { children: ReactNode }) {
  return (
    <Page className="flex px-6 pb-10">
      <div className="m-auto flex max-w-md min-w-0 flex-col items-center gap-5 text-center wrap-anywhere" aria-live="polite">
        {children}
      </div>
    </Page>
  );
}

export function WaitingPage({ children }: { children: ReactNode }) {
  return (
    <MessagePage>
      <LoadingTiles />
      <h1 role="status" className="text-lg font-semibold tracking-tight">{children}</h1>
    </MessagePage>
  );
}

export function SetupColumn({ children }: { children: ReactNode }) {
  return (
    <div className="mx-auto w-full max-w-lg min-w-0 space-y-4 px-6 pt-1 pb-10 text-sm wrap-anywhere" aria-live="polite">
      {children}
    </div>
  );
}

export function Heading({ children }: { children: ReactNode }) {
  return <h1 className="text-2xl font-semibold tracking-tight text-balance">{children}</h1>;
}

export function JoinNetwork({
  generation,
  removed = false,
  leave,
  joined,
  children,
}: {
  generation: number;
  removed?: boolean;
  leave?: () => void;
  joined?: () => void;
  children: ReactNode;
}) {
  const [review, setReview] = useState<SetupReview | null>(null);
  const [checking, setChecking] = useState(false);
  const [error, setError] = useState("");
  const input = useRef<SetupInput | null>(null);
  useEffect(
    () => () => {
      input.current = null;
    },
    [],
  );
  const { computers } = useComputers();
  const change = useChangeConnection(replacingPeer);
  const busy = checking || change.isPending;
  const adding = review?.action === "contacts";
  const others = removed ? [] : computers.filter(({ here, mine }) => mine && !here);
  const follow = adding ? [] : others.filter(({ ssh }) => ssh);
  const now = follow.filter(({ state }) => state === "running");
  const later = follow.filter(({ state }) => state !== "running");
  const stay = others.filter(({ ssh }) => !ssh);
  function back() {
    if (!review) leave?.();
    input.current = null;
    setReview(null);
    setError("");
    change.reset();
  }
  async function inspect(source?: SetupInput["source"]) {
    if (busy) return;
    setChecking(true);
    setError("");
    try {
      if (!source) {
        const file = await control.chooseSetupFile();
        if (!file) return;
        source = { file };
      }
      const next: SetupInput = { source };
      const result = await control.reviewSetup(next);
      input.current = next;
      setReview(result);
    } catch (reason) {
      setError(String(reason));
    } finally {
      setChecking(false);
    }
  }
  function join(discard = false) {
    if (!review || busy) return;
    setError("");
    change.mutate(
      async () => {
        if (!input.current) throw Error("Cancelled.");
        for (const { peerId } of follow) await control.markComputers(peerId, "move");
        try {
          return await control.finishSetup(
            input.current,
            review.fingerprint,
            review.moves || adding ? {} : confirmedLimits({}, review.recommended),
            review.replaces != null,
            generation,
            discard,
          );
        } catch (reason) {
          for (const { peerId } of follow) await control.markComputers(peerId, null);
          throw reason;
        }
      },
      { onSuccess: joined },
    );
  }
  const stalled = handoverProblem(change.error);
  const names = (list: typeof others) => list.map(({ name }) => name).join(", ");
  return (
    <fieldset disabled={busy} className="min-w-0 space-y-4">
      {(review || leave) && (
        <Button className="-ml-2" size="sm" variant="ghost" onClick={back}>
          <ArrowLeft />
          Back
        </Button>
      )}
      {adding ? (
        <>
          <Heading>Add contacts to {review.name}?</Heading>
          <p className="text-muted-foreground">
            This computer is already in {review.name}. The invitation gives it more peers to connect to. Its pages,
            saved views and your other computers stay as they are.
          </p>
          <Button size="lg" variant="outline" onClick={() => join()}>
            {change.isPending ? "Adding…" : "Add contacts"}
          </Button>
        </>
      ) : review ? (
        <>
          <Heading>Join {review.name}?</Heading>
          <dl className="divide-y rounded-lg border px-4 py-1 text-[13px]">
            <Row label={now.length ? "These move there" : "Moves there"}>
              {["This computer", ...now.map(({ name }) => name)].join(", ")}
            </Row>
            {later.length > 0 && (
              <Row label={later.length === 1 ? "Moves when it’s back" : "Move when they’re back"}>{names(later)}</Row>
            )}
            {stay.length > 0 && <Row label="Add again from there">{names(stay)}</Row>}
            {review.moves && review.moves.archiveBytes > 0 && (
              <Row label="Your pages">Come along</Row>
            )}
          </dl>
          <p className="text-muted-foreground">Others in {review.name} can store and search your pages.</p>
          {stalled && <p role="alert" className="wrap-anywhere select-text">{stalled}</p>}
          <div className="flex gap-2">
            <Button size="lg" variant="outline" onClick={() => join()}>
              {change.isPending ? "Joining…" : stalled ? "Wait" : "Join"}
            </Button>
            {stalled && !change.isPending && (
              <Button size="lg" variant="destructive" onClick={() => join(true)}>Delete anyway</Button>
            )}
          </div>
        </>
      ) : (
        <>
          {children}
          <p className="text-muted-foreground">You need an invitation from someone in the network.</p>
          <InvitationInput busy={busy} inspect={inspect} fail={setError} />
        </>
      )}
      {checking && <p role="status">Reading the invitation…</p>}
      {(error || (change.error && !stalled)) && (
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

export function FinishDeletion({ review }: { review: DeleteReview }) {
  const change = useChangeConnection(replacingPeer);
  return (
    <>
      <p className="whitespace-pre-line wrap-anywhere select-text">{review.interrupted}</p>
      {change.error && <p role="alert">{String(change.error)}</p>}
      <Button
        variant="destructive"
        disabled={change.isPending}
        onClick={() => change.mutate(async () => {
          const choices = await control.deletePeer(review.fingerprint, false);
          autoOpen.set(false);
          return choices;
        })}
      >
        {change.isPending ? "Deleting…" : "Finish deleting"}
      </Button>
    </>
  );
}

export function StartAfresh({
  generation,
  network,
  close,
  started,
}: {
  generation: number;
  network: string;
  close: () => void;
  started?: () => void;
}) {
  const change = useChangeConnection(replacingPeer);
  const review = useQuery({
    queryKey: ["review-solo", generation],
    queryFn: () => control.reviewSetup({ source: "solo" }),
    networkMode: "always",
    retry: false,
    gcTime: 0,
  });
  const data = review.data;
  const error = change.error ?? review.error;
  function start() {
    if (!data || change.isPending) return;
    change.mutate(
      () => control.finishSetup({ source: "solo" }, data.fingerprint, {}, false, generation, false),
      { onSuccess: started },
    );
  }
  return (
    <>
      <Heading>Start afresh in solo mode?</Heading>
      {review.isFetching ? (
        <p role="status">Looking…</p>
      ) : data ? (
        <>
          <p className="text-muted-foreground">
            This computer leaves {network} and starts in solo mode with a new peer ID and networking disabled.
          </p>
          {data.moves && data.moves.archiveBytes > 0 ? (
            <p className="text-muted-foreground">
              The pages your fleet fetched and your saved views stay on this computer. Pages other fleets fetched are
              not kept.
            </p>
          ) : (
            <p className="text-muted-foreground">Crawl history won’t transfer.</p>
          )}
        </>
      ) : null}
      {error && (
        <p role="alert" className="text-destructive-foreground select-text">
          {String(error)}
        </p>
      )}
      <div className="flex justify-end gap-2">
        <Button variant="outline" disabled={change.isPending} onClick={close}>
          Cancel
        </Button>
        {data && !review.isFetching && (
          <Button variant="outline" disabled={change.isPending} onClick={start}>
            {change.isPending ? "Starting…" : "Start in solo mode"}
          </Button>
        )}
      </div>
    </>
  );
}

export function DeletePeer({ close }: { close: () => void }) {
  const change = useChangeConnection(replacingPeer);
  const { computers } = useComputers();
  const others = computers.some((computer) => computer.mine && !computer.here);
  const review = useQuery({
    queryKey: ["review-delete"],
    queryFn: control.reviewDelete,
    networkMode: "always",
    retry: false,
    gcTime: 0,
  });
  const found = review.data;
  const removedWithFiles = Boolean(found?.removed && found.archiveFiles > 0);
  const stalled = handoverProblem(change.error);
  const error = stalled ? null : (change.error ?? review.error);
  const step = useStep("", change.isPending);
  if (found?.interrupted) return <FinishDeletion review={found} />;
  const remove = (discard: boolean) =>
    change.mutate(async () => {
      const choices = await control.deletePeer(found!.fingerprint, discard);
      autoOpen.set(false);
      return choices;
    });
  if (change.isPending) {
    return (
      <>
        <p role="status">{handoverProgress(step)}</p>
        {step?.step !== "resetting" && (
          <Button variant="outline" onClick={() => void control.cancelRemoval(found!.fingerprint)}>
            Cancel
          </Button>
        )}
      </>
    );
  }
  return (
    <>
      {review.isFetching ? (
        <p role="status">Looking…</p>
      ) : !found ? (
        !error && <p>There’s nothing to delete.</p>
      ) : removedWithFiles ? (
        <>
          <p className="wrap-anywhere select-text">
            This computer was removed from its network and cannot hand over its pages. Deleting it permanently removes{" "}
            {count(found.archiveFiles, "archive file")} ({amount("disk_bytes", found.archiveBytes)}) stored here.
          </p>
          <p className="text-muted-foreground">
            Join again or start afresh in solo mode to keep the pages your fleet fetched.
          </p>
        </>
      ) : found.removed ? (
        <p className="wrap-anywhere select-text">
          This computer was removed from its network. It holds no captures.
        </p>
      ) : (
        <>
          <p className="wrap-anywhere select-text">
            {stalled ?? "OWC hands the pages to other computers in the network before deleting this peer. It starts the peer if it’s stopped."}
          </p>
          {!others && <p>If this is the only computer in your fleet, you also lose your crawls and saved views.</p>}
        </>
      )}
      {error && (
        <p role="alert" className="text-destructive-foreground select-text">
          {String(error)}
        </p>
      )}
      <div className="flex justify-end gap-2">
        <Button variant="outline" onClick={close}>Cancel</Button>
        {found && !review.isFetching && (
          <>
            {stalled && <Button variant="outline" onClick={() => remove(false)}>Wait</Button>}
            <Button variant="destructive" onClick={() => remove(Boolean(stalled || removedWithFiles))}>
              {stalled || removedWithFiles ? "Delete anyway" : others ? "Remove" : "Delete peer"}
            </Button>
          </>
        )}
      </div>
    </>
  );
}
