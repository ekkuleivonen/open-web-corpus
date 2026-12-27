import { useMutation, useQuery } from "@tanstack/react-query";
import { type FormEvent, useEffect, useEffectEvent, useState } from "react";
import { Button } from "@/components/ui/button";
import { DialogFooter } from "@/components/ui/dialog";
import { Input } from "@/components/ui/input";
import { addressName, type Computer, nameOf, openDialog, parseAddress } from "@/features/computers/list";
import { Problem, Row, Shell, Working } from "@/features/computers/parts";
import { handoverProblem, useStep } from "@/features/computers/steps";
import { NetworkName } from "@/features/network/network-name";
import { useChangeConnection } from "@/features/network/queries";
import { control, type ComputerReview, type SignIn } from "@/lib/control";
import { formatNumber } from "@/lib/text";

type Props = { address: string | null; network: string; others: Computer[]; close: () => void };

export function AddComputer({ address, network, others, close }: Props) {
  const [edited, setName] = useState<string>();
  const [text, setText] = useState(address ?? "");
  const [ssh, setSsh] = useState<string | null>(null);
  const [trusted, trust] = useState<string | null>(null);
  const [keep, choose] = useState<"mine" | "theirs">("mine");
  const hosts = useQuery({ queryKey: ["ssh-hosts"], queryFn: control.sshHosts, networkMode: "always" });
  const change = useChangeConnection();
  const look = useMutation({
    networkMode: "always",
    meta: { inlineError: true },
    mutationFn: async ({ ssh, key, password }: { ssh: string; key: string | null; password: string | null }) => {
      const signIn = await control.signIn(ssh, key, password);
      if (signIn.state !== "ready") return { signIn, review: null };
      return { signIn, review: await control.reviewComputer(ssh) };
    },
  });
  const add = useMutation({
    networkMode: "always",
    meta: { inlineError: true },
    mutationFn: async (review: ComputerReview) => {
      const moved = review.direction === "there" || (review.direction === "ask" && keep === "theirs");
      const follow = moved ? others.filter((other) => other.ssh && other.ssh !== ssh) : [];
      for (const { peerId } of follow) await control.markComputers(peerId, "move");
      const choices = await change
        .mutateAsync(() => control.addComputer(ssh!, review, review.direction === "ask" ? keep : null))
        .catch(async (reason) => {
          for (const { peerId } of follow) await control.markComputers(peerId, null);
          throw reason;
        });
      const peerId = choices.saved.find(({ target }) => target.ssh === ssh)?.peerId;
      if (moved && peerId) openDialog.set({ peerId });
      return peerId;
    },
  });
  const step = useStep(ssh, add.isPending);
  const start = useEffectEvent((address: string) => {
    const next = parseAddress(address);
    if (!next) return;
    add.reset();
    setName(undefined);
    trust(null);
    setSsh(next);
    look.mutate({ ssh: next, key: null, password: null });
  });
  useEffect(() => {
    if (address) start(address);
  }, [address]);
  const review = look.data?.review ?? null;
  const networkName = edited ?? review?.suggestedName;
  const signIn = look.data?.signIn;
  const name = ssh ? nameOf(ssh, undefined, "") : "";
  const title = review ? displayName(ssh!, review) : name;
  const stalled = handoverProblem(add.error);
  const error = stalled ?? add.error ?? look.error;
  const named = (review: ComputerReview) =>
    networkName === undefined ? review : { ...review, networkName: networkName.trim() };

  if (add.isPending || add.isSuccess)
    return (
      <Shell title={add.isSuccess ? `${title} is one of your computers` : `Adding ${title}`} close={close}>
        {add.isPending && <Working>{progress(step?.step, review)}</Working>}
        <DialogFooter>
          {add.isSuccess && add.data && (
            <Button variant="ghost" onClick={() => openDialog.set({ peerId: add.data! })}>
              Show it
            </Button>
          )}
          <Button variant="outline" onClick={close}>
            {add.isSuccess ? "Done" : "Close"}
          </Button>
        </DialogFooter>
      </Shell>
    );
  if (look.isPending)
    return (
      <Shell title={`Add ${name}`} close={close}>
        <Working>{look.variables?.password ? "Signing in…" : "Looking at it…"}</Working>
      </Shell>
    );
  if (review?.direction === "already")
    return (
      <Shell title={`${title} is already yours`} close={close}>
        <DialogFooter>
          <Button
            variant="outline"
            onClick={() =>
              add.mutate(review, {
                onSuccess: (peerId) => (peerId ? openDialog.set({ peerId }) : close()),
              })
            }
          >
            {review.peer?.state === "running" ? "Show it" : "Start it"}
          </Button>
        </DialogFooter>
      </Shell>
    );
  if (review)
    return (
      <Shell title={review.direction === "ask" ? `${title} is in another network` : `Add ${title}?`} close={close}>
        {review.direction === "ask" && (
          <Question
            name={title}
            mine={network}
            theirs={review.peer?.name ?? "Its network"}
            keep={keep}
            choose={choose}
          />
        )}
        <dl className="divide-y text-[13px]">
          {review.direction !== "ask" && (
            <Row label="Computer">
              {review.cores} cores · {formatNumber(Math.round(review.storageMb / 1000))} GB free
            </Row>
          )}
          {review.preparation !== "ready" && (
            <Row label="OWC">{review.preparation === "install" ? "Will be installed" : "Will be updated"}</Row>
          )}
          {review.direction === "there" && (
            <Row label="Network">
              This computer moves to {review.peer?.name ?? "its network"}
            </Row>
          )}
          {(review.peer || review.direction === "there") && review.direction !== "ask" && (
            <Row label={review.direction === "there" ? "Your pages" : "Its pages"}>Come along</Row>
          )}
        </dl>
        {networkName !== undefined && <NetworkName name={networkName} setName={setName} />}
        <Problem error={error} />
        <DialogFooter>
          <Button variant="outline" onClick={close}>
            Cancel
          </Button>
          <Button
            variant="outline"
            disabled={networkName !== undefined && !networkName.trim()}
            onClick={() => add.mutate(named(review))}
          >
            {stalled ? "Wait" : review.direction === "ask" ? "Continue" : "Add"}
          </Button>
          {stalled && (
            <Button variant="destructive" onClick={() => add.mutate({ ...named(review), discard: true })}>
              Delete anyway
            </Button>
          )}
        </DialogFooter>
      </Shell>
    );
  if (ssh && signIn && signIn.state !== "ready")
    return (
      <SignInForm
        key={signIn.state}
        name={name}
        ssh={ssh}
        signIn={signIn}
        close={close}
        submit={(password) => {
          const key = signIn.state === "trust" ? signIn.key : trusted;
          trust(key);
          look.mutate({ ssh, key, password });
        }}
      />
    );
  const matching = (hosts.data ?? []).filter(({ name, address }) =>
    `${name} ${address ?? ""}`.toLowerCase().includes(text.trim().toLowerCase()),
  );
  return (
    <Shell title="Add a computer" description="Any Linux computer you can sign in to over SSH." close={close}>
      <form
        className="space-y-3"
        onSubmit={(event) => {
          event.preventDefault();
          start(text);
        }}
      >
        <Input
          autoFocus
          aria-label="Address"
          value={text}
          onChange={(event) => setText(event.target.value)}
          placeholder="alice@my-server"
          spellCheck={false}
          autoCapitalize="off"
          autoCorrect="off"
        />
        {matching.length > 0 && (
          <div>
            <p className="mb-1 text-xs text-muted-foreground">From your SSH settings</p>
            <ul className="-mx-2 max-h-48 overflow-y-auto">
              {matching.map(({ name, address }) => (
                <li key={name}>
                  <button
                    type="button"
                    className="flex w-full items-center gap-3 rounded-md px-2 py-1.5 text-left text-[13px] hover:bg-accent"
                    onClick={() => {
                      setText(name);
                      start(name);
                    }}
                  >
                    <span className="min-w-0 flex-1 truncate">{name}</span>
                    <span className="shrink-0 text-xs text-muted-foreground">{address}</span>
                  </button>
                </li>
              ))}
            </ul>
          </div>
        )}
        <Problem error={error} />
        <DialogFooter>
          <Button type="button" variant="outline" onClick={close}>
            Cancel
          </Button>
          <Button variant="outline" disabled={!parseAddress(text)}>
            Continue
          </Button>
        </DialogFooter>
      </form>
    </Shell>
  );
}

function displayName(ssh: string, review: ComputerReview) {
  const name = nameOf(ssh, undefined, "");
  return name === addressName(ssh) && name !== ssh ? review.computer.hostname || name : name;
}

function progress(step: string | undefined, review: ComputerReview | null) {
  if (step === "installing") return "Installing OWC there…";
  if (step === "updating") return "Updating OWC there…";
  if (step === "starting") return "Starting it…";
  if (step === "joining") return review?.direction === "there" ? "Moving this computer…" : "Joining your computers…";
  return "Getting ready…";
}

function SignInForm({
  name,
  ssh,
  signIn,
  submit,
  close,
}: {
  name: string;
  ssh: string;
  signIn: Exclude<SignIn, { state: "ready" }>;
  submit: (password: string | null) => void;
  close: () => void;
}) {
  const [password, setPassword] = useState("");
  function send(event: FormEvent<HTMLFormElement>) {
    event.preventDefault();
    submit(password || null);
  }
  const user = /^(?:ssh:\/\/)?([^@]+)@/.exec(ssh)?.[1];
  return (
    <Shell title={signIn.state === "trust" ? `First time connecting to ${name}` : `Sign in to ${name}`} close={close}>
      <form className="space-y-3 text-[13px]" onSubmit={send}>
        {signIn.state === "trust" ? (
          <>
            <p>OWC hasn’t seen this computer before. This is the key it showed:</p>
            <p className="font-mono text-xs break-all text-muted-foreground select-text">{signIn.key}</p>
          </>
        ) : (
          <>
            <Input
              autoFocus
              required
              name="password"
              type="password"
              value={password}
              onChange={(event) => setPassword(event.target.value)}
              autoComplete="off"
              aria-label="Password"
              placeholder={
                signIn.state === "passphrase" ? "Password for your SSH key" : `Password${user ? ` for ${user}` : ""}`
              }
            />
            {signIn.wrong ? (
              <p role="alert" className="text-destructive-foreground">
                That password didn’t work.
              </p>
            ) : (
              signIn.state === "password" && (
                <p className="text-muted-foreground">You’re asked once. After that, OWC uses an SSH key.</p>
              )
            )}
          </>
        )}
        <DialogFooter>
          <Button type="button" variant="outline" onClick={close}>
            Cancel
          </Button>
          <Button variant="outline">{signIn.state === "trust" ? "Trust it" : "Sign in"}</Button>
        </DialogFooter>
      </form>
    </Shell>
  );
}

function Question({
  name,
  mine,
  theirs,
  keep,
  choose,
}: {
  name: string;
  mine: string;
  theirs: string;
  keep: "mine" | "theirs";
  choose: (keep: "mine" | "theirs") => void;
}) {
  return (
    <fieldset className="space-y-2 text-[13px]">
      <legend className="mb-2">Which network do you want to keep?</legend>
      {(
        [
          ["mine", mine, `${name} moves here.`],
          ["theirs", theirs, "Your computers move there. Others in it can store and search your pages."],
        ] as const
      ).map(([value, label, note]) => (
        <label
          key={value}
          className="flex items-start gap-3 rounded-lg border p-3 has-checked:border-foreground/60 has-focus-visible:ring-2"
        >
          <input
            type="radio"
            name="keep"
            className="mt-0.5 accent-foreground"
            checked={keep === value}
            onChange={() => choose(value)}
          />
          <span>
            {label}
            <span className="block text-xs text-muted-foreground">{note}</span>
          </span>
        </label>
      ))}
    </fieldset>
  );
}
