import { Copy, KeyRound, Laptop, Mail } from "lucide-react";
import { useState } from "react";
import { Button } from "@/components/ui/button";
import { Dialog, DialogContent, DialogDescription, DialogHeader, DialogTitle } from "@/components/ui/dialog";
import { FirstRemotePeer } from "@/features/network/first-remote-peer";
import { control, type NetworkStatus } from "@/lib/control";

export function Invitations({ status, newFleet = false }: { status: NetworkStatus; newFleet?: boolean }) {
  const { ssh } = status;
  const [dialog, show] = useState<"add" | "ssh" | null>(null);
  const [busy, setBusy] = useState(false);
  const [message, setMessage] = useState("");
  const [error, setError] = useState("");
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
            : "Private invitation saved. Open it in Join a network on the other computer, then delete both copies.",
        );
      }
    } catch (reason) {
      setError(String(reason));
    } finally {
      setBusy(false);
    }
  }
  const feedback = error ? (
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
        <p>
          For a backup or private invitation, run <code>owc fleet backup my-fleet.key</code> or{" "}
          <code>owc fleet invite desktop.invitation</code> on {ssh}. Never publish either file.
        </p>
      )}
      <div className="flex flex-wrap gap-2">
        {!ssh && (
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
              <Button onClick={() => show("ssh")}>SSH…</Button>
              <p>
                This private invitation contains your fleet secret. Never publish it. Transfer it privately to your
                other computer and delete both copies after joining.
              </p>
              <Button variant="outline" disabled={busy} onClick={() => void act("invite")}>
                <KeyRound />
                Save private invitation…
              </Button>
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
      setMessage("Invitation copied. They can paste it into Join a network or owc join.");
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
