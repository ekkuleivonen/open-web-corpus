import { useQuery } from "@tanstack/react-query";
import { Copy, Mail } from "lucide-react";
import { useEffect, useEffectEvent, useState } from "react";
import { inviting } from "@/app/session";
import { Button } from "@/components/ui/button";
import { DialogFooter } from "@/components/ui/dialog";
import { NetworkName } from "@/features/network/network-name";
import { Problem, Shell } from "@/features/computers/parts";
import { useChangeConnection } from "@/features/network/queries";
import { control } from "@/lib/control";
import { useStore } from "@/lib/store";

export function InviteSomeone() {
  return (
    <Button variant="outline" size="xs" onClick={() => inviting.set(true)}>
      <Mail />
      Invite someone
    </Button>
  );
}

export function InviteDialog({ alone, generation }: { alone: boolean; generation: number }) {
  if (!useStore(inviting)) return null;
  return alone ? <NameNetwork generation={generation} /> : <Invitation />;
}

const close = () => inviting.set(false);

function NameNetwork({ generation }: { generation: number }) {
  const suggestion = useQuery({
    queryKey: ["suggested-network-name"],
    queryFn: control.suggestedNetworkName,
    networkMode: "always",
    retry: false,
  });
  const [edited, setName] = useState<string>();
  const name = edited ?? suggestion.data ?? "";
  const change = useChangeConnection();
  function start() {
    change.mutate(async () => {
      const input = { source: { create: name.trim() } };
      const review = await control.reviewSetup(input);
      return control.finishSetup(input, review.fingerprint, {}, false, generation);
    });
  }
  return (
    <Shell title="Invite someone" close={close}>
      <form
        className="space-y-3 text-[13px]"
        onSubmit={(event) => {
          event.preventDefault();
          if (name.trim()) start();
        }}
      >
        <NetworkName name={name} setName={setName} />
        <Problem error={change.error} />
        <DialogFooter>
          <Button type="button" variant="outline" onClick={close}>
            Cancel
          </Button>
          <Button variant="outline" disabled={!name.trim() || change.isPending}>
            {change.isPending ? "Getting ready…" : "Continue"}
          </Button>
        </DialogFooter>
      </form>
    </Shell>
  );
}

function Invitation() {
  const [ticket, setTicket] = useState("");
  const [copied, setCopied] = useState(false);
  const [error, setError] = useState("");
  async function prepare() {
    setError("");
    try {
      setTicket(await control.networkInvitation());
    } catch {
      setError("Couldn’t get an invitation. Try again.");
    }
  }
  const start = useEffectEvent(() => void prepare());
  useEffect(() => start(), []);
  async function copy() {
    try {
      await navigator.clipboard.writeText(ticket);
      setCopied(true);
    } catch {
      setError("Couldn’t copy the invitation. Try again.");
    }
  }
  return (
    <Shell title="Invite someone" close={close}>
      <p className="text-[13px]">
        Anyone with the invitation can join and invite others. They can store and search your pages. You can’t take an
        invitation back.
      </p>
      <Problem error={error} />
      <DialogFooter>
        <Button variant="outline" onClick={close}>
          {copied ? "Done" : "Cancel"}
        </Button>
        <Button variant="outline" disabled={!ticket && !error} onClick={() => void (ticket ? copy() : prepare())}>
          <Copy />
          {copied ? "Copied" : ticket ? "Copy invitation" : error ? "Try again" : "Getting it ready…"}
        </Button>
      </DialogFooter>
    </Shell>
  );
}
