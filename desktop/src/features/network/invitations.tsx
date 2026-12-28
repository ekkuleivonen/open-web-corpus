import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { Copy, Mail } from "lucide-react";
import { useState } from "react";
import { inviting } from "@/app/session";
import { Button } from "@/components/ui/button";
import { DialogFooter } from "@/components/ui/dialog";
import { NetworkName } from "@/features/network/network-name";
import { Problem, Row, Shell } from "@/features/computers/parts";
import { useChangeConnection } from "@/features/network/queries";
import { peerKeys } from "@/features/peer/queries";
import { control, type PeerStatus } from "@/lib/control";
import { createStore, useStore } from "@/lib/store";
import { networkLabel } from "@/lib/text";

export function InviteSomeone() {
  return (
    <Button variant="outline" size="xs" onClick={() => inviting.set(true)}>
      <Mail />
      Invite someone
    </Button>
  );
}

type Props = { peer: PeerStatus; network: string; generation: number };

export function InviteDialog(props: Props) {
  return useStore(inviting) ? <Invite {...props} /> : null;
}

const copied = createStore(false);

function close() {
  inviting.set(false);
  copied.set(false);
}

async function copyWhenReady(invitation: Promise<string>) {
  const text = invitation.then((ticket) => new Blob([ticket], { type: "text/plain" }));
  const written = navigator.clipboard.write([new ClipboardItem({ "text/plain": text })]).then(
    () => true,
    () => false,
  );
  await invitation;
  if (!(await written)) throw new Error("Couldn’t copy the invitation. Try again.");
}

function Invite({ peer, network, generation }: Props) {
  const client = useQueryClient();
  const change = useChangeConnection();
  const done = useStore(copied);
  const named = !peer.solo && network !== peer.networkId.slice(0, 12);
  const editable = Boolean(peer.solo || peer.canRename);
  const suggestion = useQuery({
    queryKey: ["suggested-network-name"],
    queryFn: control.suggestedNetworkName,
    enabled: editable && !named,
    networkMode: "always",
    retry: false,
  });
  const [edited, setEdited] = useState<string>();
  const name = edited ?? (named ? network : suggestion.data) ?? "";
  async function invitation() {
    if (peer.solo) {
      const input = { source: { create: name.trim() } };
      await change.mutateAsync(async () => {
        const review = await control.reviewSetup(input);
        return control.finishSetup(input, review.fingerprint, {}, false, generation);
      });
    }
    return control.networkInvitation(peer.canRename ? name.trim() : null);
  }
  const copy = useMutation({
    networkMode: "always",
    meta: { inlineError: true },
    mutationFn: () => copyWhenReady(invitation()),
    onSuccess: () => copied.set(true),
    onSettled: () => client.invalidateQueries({ queryKey: peerKeys.status }),
  });
  return (
    <Shell title="Invite someone" close={close}>
      <form
        className="space-y-3 text-[13px]"
        onSubmit={(event) => {
          event.preventDefault();
          if (!copy.isPending && (!editable || name.trim())) copy.mutate();
        }}
      >
        {editable ? (
          <NetworkName
            name={name}
            setName={(next) => {
              setEdited(next);
              copied.set(false);
            }}
          />
        ) : (
          <dl>
            <Row label="Network name">{networkLabel(network, peer.networkId)}</Row>
          </dl>
        )}
        <p>
          Anyone with the invitation can join and invite others. They can store and search your pages. You can’t take an
          invitation back.
        </p>
        <Problem error={copy.error} />
        <DialogFooter>
          <Button type="button" variant="outline" onClick={close}>
            {done ? "Done" : "Cancel"}
          </Button>
          <Button variant="outline" disabled={copy.isPending || (editable && !name.trim())}>
            <Copy />
            {copy.isPending ? "Getting it ready…" : done ? "Copied" : "Copy invitation"}
          </Button>
        </DialogFooter>
      </form>
    </Shell>
  );
}
