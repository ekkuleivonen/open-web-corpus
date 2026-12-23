import { listen } from "@tauri-apps/api/event";
import { Copy, KeyRound, Laptop, Mail } from "lucide-react";
import { useEffect, useEffectEvent, useRef, useState } from "react";
import { Button } from "@/components/ui/button";
import { Dialog, DialogContent, DialogDescription, DialogHeader, DialogTitle } from "@/components/ui/dialog";
import { FirstRemotePeer } from "@/features/network/first-remote-peer";
import { control, type ClipboardStatus, type NetworkStatus } from "@/lib/control";
import { copyText } from "@/lib/native";

export function Invitations({
  status,
  newFleet = false,
  showBackup = true,
}: {
  status: NetworkStatus;
  newFleet?: boolean;
  showBackup?: boolean;
}) {
  const { ssh } = status;
  const [dialog, show] = useState<"add" | "ssh" | null>(null);
  const [busy, setBusy] = useState(false);
  const [message, setMessage] = useState("");
  const [error, setError] = useState("");
  const [expiresAt, setExpiresAt] = useState<number | null>(null);
  const [hasActive, setHasActive] = useState(false);
  const [clearError, setClearError] = useState<string | null>(null);
  const [now, setNow] = useState(() => Date.now());
  const activeRef = useRef(false);
  const clearingRef = useRef(false);

  function syncClipboard(next: ClipboardStatus) {
    if (next.active && next.remainingMs > 0) {
      const current = Date.now();
      activeRef.current = true;
      setHasActive(true);
      setNow(current);
      setExpiresAt(current + next.remainingMs);
      setClearError(next.clearError);
    } else if (next.active) {
      activeRef.current = true;
      setHasActive(true);
      setExpiresAt(null);
      setClearError(next.clearError);
    } else {
      activeRef.current = false;
      setHasActive(false);
      setExpiresAt(null);
      setClearError(null);
    }
  }

  const onClipboardEvent = useEffectEvent((next: ClipboardStatus) => {
    const wasActive = activeRef.current;
    syncClipboard(next);
    if (next.clearError) {
      setMessage("");
    } else if (wasActive && !next.active && !clearingRef.current) {
      setMessage("Clipboard cleared.");
    }
  });

  useEffect(() => {
    let active = true;
    const stop = listen<ClipboardStatus>("private-clipboard", (event) => {
      if (active) onClipboardEvent(event.payload);
    }).catch(() => () => {});
    return () => {
      active = false;
      void stop.then((unlisten) => unlisten());
    };
  }, []);

  useEffect(() => {
    if (dialog !== "add" || ssh) return;
    let mounted = true;
    void control
      .privateInvitationStatus()
      .then((next) => {
        if (mounted) syncClipboard(next);
      })
      .catch(() => {});
    return () => {
      mounted = false;
    };
  }, [dialog, ssh]);

  useEffect(() => {
    if (expiresAt === null) return;
    const timer = setInterval(() => {
      const current = Date.now();
      setNow(current);
      if (current >= expiresAt) {
        void control
          .privateInvitationStatus()
          .then(syncClipboard)
          .catch(() => {});
      }
    }, 250);
    return () => clearInterval(timer);
  }, [expiresAt]);

  const remainingSeconds = expiresAt === null ? 0 : Math.max(0, Math.ceil((expiresAt - now) / 1000));

  function clear() {
    setError("");
    setMessage("");
  }
  async function act(action: "invite" | "backup") {
    clear();
    setBusy(true);
    try {
      if (await control.savePrivateFile(action)) {
        setMessage(
          action === "backup"
            ? "Fleet secret saved. Keep it private."
            : "Fleet invitation saved. Open it in Join a network on the other computer, then delete both copies.",
        );
      }
    } catch (reason) {
      setError(String(reason));
    } finally {
      setBusy(false);
    }
  }
  async function copyPrivate() {
    clear();
    setBusy(true);
    try {
      const next = await control.copyPrivateInvitation();
      syncClipboard(next);
    } catch (reason) {
      setError(String(reason));
      void control
        .privateInvitationStatus()
        .then(syncClipboard)
        .catch(() => {});
    } finally {
      setBusy(false);
    }
  }
  async function clearPrivate() {
    clear();
    setBusy(true);
    clearingRef.current = true;
    try {
      const outcome = await control.clearPrivateInvitation();
      activeRef.current = false;
      setHasActive(false);
      setExpiresAt(null);
      setClearError(null);
      setMessage(
        outcome === "alreadyChanged"
          ? "Clipboard already changed; left untouched."
          : "Clipboard cleared.",
      );
    } catch (reason) {
      setClearError(String(reason));
    } finally {
      clearingRef.current = false;
      setBusy(false);
    }
  }
  const feedback = error && error !== clearError ? (
    <p role="alert" className="text-destructive-foreground">
      {error}
    </p>
  ) : (
    message && <p role="status">{message}</p>
  );
  return (
    <div className="space-y-3 text-[13px]">
      {newFleet && (
        <p>
          Save your fleet secret somewhere safe away from this computer. You’ll need it to recover your fleet. OWC
          cannot recover it for you.
        </p>
      )}
      {ssh && (
        <div className="space-y-1.5 rounded-lg border bg-panel p-2.5 text-xs">
          <p className="text-muted-foreground">Run on {ssh} (never publish either file):</p>
          <div className="flex flex-wrap gap-1.5">
            {["owc fleet backup my-fleet.key", "owc fleet invite desktop.invitation"].map((cmd) => (
              <button
                key={cmd}
                type="button"
                onClick={() => copyText(cmd)}
                title={`Copy ${cmd}`}
                className="inline-flex items-center gap-1.5 rounded border bg-background px-2 py-1 font-mono text-[11px] hover:bg-accent"
              >
                <span>{cmd}</span>
                <Copy className="size-3 text-muted-foreground" />
              </button>
            ))}
          </div>
        </div>
      )}
      <div className="flex flex-wrap gap-2">
        {!ssh && showBackup && (
          <Button disabled={busy} variant="outline" onClick={() => void act("backup")}>
            <KeyRound />
            Save fleet secret…
          </Button>
        )}
        <Button
          disabled={busy}
          variant="outline"
          onClick={() => {
            clear();
            show("add");
          }}
        >
          <Laptop />
          Add another computer
        </Button>
      </div>
      {!dialog && feedback}
      <Dialog
        open={!!dialog}
        onOpenChange={(open) => {
          if (!open && !busy) {
            clear();
            show(null);
          }
        }}
      >
        <DialogContent className="text-sm" showCloseButton={!busy}>
          <DialogHeader>
            <DialogTitle>Add another computer</DialogTitle>
            <DialogDescription>Your other computer will share your fleet and have its own peer ID.</DialogDescription>
          </DialogHeader>
          {ssh ? (
            <p>
              On {ssh}, run <code>owc fleet add user@computer</code> or save a private invitation with{" "}
              <code>owc fleet invite desktop.invitation</code>. The fleet secret must stay on the computer holding
              it until you choose a destination.
            </p>
          ) : dialog === "ssh" ? (
            <FirstRemotePeer fleet={status} setPreparing={setBusy} ready={() => show(null)} />
          ) : (
            <>
              <div role="note" className="space-y-1 rounded-lg border border-warning/35 bg-warning/10 p-3 text-xs">
                <p className="font-medium text-warning-foreground">
                  This fleet invitation contains your fleet secret.
                </p>
                <p className="text-muted-foreground">
                  Never publish it. Anyone with it can act as your fleet. Paste it only into Join a network on your
                  own computer.
                </p>
              </div>
              <Button disabled={busy} onClick={() => void copyPrivate()}>
                <Copy />
                Copy private invitation
              </Button>
              {clearError ? (
                <div className="flex items-center justify-between gap-2 rounded-lg border border-destructive/35 bg-destructive/8 px-3 py-2 text-xs">
                  <p role="alert" className="text-destructive-foreground">
                    {clearError}
                  </p>
                  <Button size="sm" variant="outline" disabled={busy} onClick={() => void clearPrivate()}>
                    Clear now
                  </Button>
                </div>
              ) : remainingSeconds > 0 ? (
                <div className="flex items-center justify-between gap-2 rounded-lg border bg-muted/30 px-3 py-2 text-xs">
                  <p role="status">
                    Fleet invitation copied. Clears in {remainingSeconds} s unless you copy something else.
                  </p>
                  <Button size="sm" variant="outline" disabled={busy} onClick={() => void clearPrivate()}>
                    Clear now
                  </Button>
                </div>
              ) : (
                hasActive && (
                  <div className="flex items-center justify-between gap-2 rounded-lg border bg-muted/30 px-3 py-2 text-xs">
                    <p role="status">Clearing clipboard…</p>
                    <Button size="sm" variant="outline" disabled={busy} onClick={() => void clearPrivate()}>
                      Clear now
                    </Button>
                  </div>
                )
              )}
              <div className="flex flex-wrap gap-2 pt-1">
                <Button variant="outline" disabled={busy} onClick={() => void act("invite")}>
                  <KeyRound />
                  Save private invitation…
                </Button>
                <Button variant="outline" disabled={busy} onClick={() => show("ssh")}>
                  Linux via SSH…
                </Button>
              </div>
            </>
          )}
          {feedback}
        </DialogContent>
      </Dialog>
    </div>
  );
}

export function InviteSomeone() {
  const [open, setOpen] = useState(false);
  const [busy, setBusy] = useState(false);
  const [ticket, setTicket] = useState("");
  const [message, setMessage] = useState("");
  const [error, setError] = useState("");
  async function invite() {
    setError("");
    setMessage("");
    setBusy(true);
    setOpen(true);
    try {
      setTicket(await control.networkInvitation());
    } catch {
      setError("Could not get an invitation. Check the connection and try again.");
    } finally {
      setBusy(false);
    }
  }
  async function copy() {
    setError("");
    setMessage("");
    try {
      await navigator.clipboard.writeText(ticket);
      setMessage("Invitation copied. Paste it into Join a network.");
    } catch {
      setError("Could not copy the invitation. Check the peer and clipboard permissions, then try again.");
    }
  }
  return (
    <>
      <Button disabled={busy} variant="outline" onClick={() => void invite()}>
        <Mail />
        Invite someone
      </Button>
      <Dialog
        open={open}
        onOpenChange={(next) => {
          if (!next && !busy) {
            setTicket("");
            setOpen(false);
          }
        }}
      >
        <DialogContent className="text-sm" showCloseButton={!busy}>
          <DialogHeader>
            <DialogTitle>Invite someone</DialogTitle>
            <DialogDescription>
              They’ll have their own fleet. This network invitation does not contain your fleet secret.
            </DialogDescription>
          </DialogHeader>
          <p>
            Anyone with a copy can join and invite others. If you publish the invitation, taking it down won’t revoke
            copies. Only share with people you trust.
          </p>
          {!ticket && error ? (
            <Button onClick={() => void invite()}>Retry</Button>
          ) : (
            <Button disabled={busy || !ticket} onClick={() => void copy()}>
              <Copy />
              {ticket ? "Copy invitation" : "Preparing invitation…"}
            </Button>
          )}
          {error ? (
            <p role="alert" className="text-destructive-foreground">
              {error}
            </p>
          ) : (
            message && <p role="status">{message}</p>
          )}
        </DialogContent>
      </Dialog>
    </>
  );
}
