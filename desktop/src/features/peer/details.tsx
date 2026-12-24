import { type ReactNode, useState } from "react";
import { Cloud, Computer, Laptop, Monitor, Pencil, Server } from "lucide-react";
import { InspectorSection } from "@/components/layout/screen";
import { Timestamp } from "@/components/timestamp";
import { Button } from "@/components/ui/button";
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from "@/components/ui/dialog";
import { Input } from "@/components/ui/input";
import { Editor, changes } from "@/features/network/contribution";
import { amount } from "@/lib/text";
import type { Operation, PeerDetails, PeerIcon, Profile } from "@/lib/control";

const icons = { Laptop, Desktop: Monitor, Server, "Cloud VM": Cloud, Other: Computer };

export function PeerLabel({ profile, id, local = false }: { profile?: Profile; id: string; local?: boolean }) {
  const Icon = icons[profile?.icon ?? "Other"];
  return (
    <span className="flex min-w-0 items-center gap-2 font-medium">
      <Icon className="size-4 shrink-0" />
      <span className="truncate" title={profile?.name || id}>
        {profile?.name || (local ? "This computer" : `${id.slice(0, 10)}…`)}
      </span>
    </span>
  );
}

type Save = (operation: Operation) => void;

export function Rename({ profile, save }: { profile: Profile; save?: Save }) {
  const [open, show] = useState(false);
  return (
    <Dialog open={open} onOpenChange={show}>
      {save && (
        <Button
          size="xs"
          variant="ghost"
          onClick={() => show(true)}
          className="text-muted-foreground hover:text-foreground"
        >
          <Pencil />
          Edit name and icon
        </Button>
      )}
      <DialogContent>
        <DialogHeader>
          <DialogTitle>Edit name and icon</DialogTitle>
          <DialogDescription>
            Saved on this peer and visible only to your fleet.
          </DialogDescription>
        </DialogHeader>
        <form
          className="space-y-4 text-sm"
          onSubmit={(e) => {
            e.preventDefault();
            if (!save) return;
            const data = new FormData(e.currentTarget);
            save({ Rename: { name: String(data.get("name")).trim(), icon: data.get("icon") as PeerIcon } });
            show(false);
          }}
        >
          <label className="block space-y-1">
            Peer name
            <Input name="name" maxLength={128} defaultValue={profile.name} autoFocus />
          </label>
          <fieldset>
            <legend className="mb-2">Icon</legend>
            <div className="flex flex-wrap gap-2">
              {Object.entries(icons).map(([label, Icon]) => (
                <label
                  key={label}
                  className="flex flex-1 flex-col items-center gap-1 rounded-lg border p-2 text-xs whitespace-nowrap has-checked:border-primary has-checked:bg-primary/5 has-focus-visible:ring-2"
                >
                  <input
                    className="sr-only"
                    type="radio"
                    name="icon"
                    value={label}
                    defaultChecked={label === profile.icon}
                  />
                  <Icon className="size-5" />
                  {label}
                </label>
              ))}
            </div>
          </fieldset>
          {!save && <p role="status">Wait for a fresh reply before saving.</p>}
          <DialogFooter>
            <Button type="button" variant="outline" onClick={() => show(false)}>
              Cancel
            </Button>
            <Button disabled={!save}>Save changes</Button>
          </DialogFooter>
        </form>
      </DialogContent>
    </Dialog>
  );
}

const resources = [
  ["CPU", "cpu_millicores"],
  ["Memory", "memory_bytes"],
  ["Storage", "disk_bytes"],
] as const;

export function Details({ info, save, network }: { info: PeerDetails; save?: Save; network: string }) {
  const [draft, edit] = useState<PeerDetails | null>(null);
  return (
    <>
      <InspectorSection title="Computer resources">
        <div className="overflow-x-auto">
          <table className="w-full text-right text-xs whitespace-nowrap tabular-nums">
            <thead className="text-muted-foreground">
              <tr>
                {["Resource", "Capacity", "Available", "Contribution"].map((label) => (
                  <th key={label} className="type-label pb-1.5 font-medium first:text-left not-first:pl-2">
                    {label}
                  </th>
                ))}
              </tr>
            </thead>
            <tbody>
              {resources.map(([label, key]) => (
                <tr key={key} className="border-t">
                  <th className="py-2 text-left font-medium">{label}</th>
                  <td className="type-telemetry pl-2 text-[11.5px] text-muted-foreground">{amount(key, info.capacity[key])}</td>
                  <td className="type-telemetry pl-2 text-[11.5px] text-muted-foreground">{amount(key, info.available[key])}</td>
                  <td className="type-telemetry pl-2 text-[11.5px] font-medium text-foreground">{amount(key, info.contribution[key])}</td>
                </tr>
              ))}
            </tbody>
          </table>
        </div>
        <p className="text-xs text-muted-foreground">
          Contribution is an estimate, not usage or a reservation.
        </p>
        {info.limits ? (
          <div className="flex flex-wrap items-center justify-between gap-1 text-xs">
            <p>
              <span className="mr-2 text-muted-foreground">Saved limits</span>
              {resources
                .flatMap(([label, key]) => {
                  const value = info.limits![key];
                  return value == null ? [] : [`${label} ${amount(key, value)}`];
                })
                .join(" · ") || "Use recommendations"}
            </p>
            {save && (
              <Button
                size="xs"
                variant="ghost"
                className="text-muted-foreground hover:text-foreground"
                onClick={() => edit(info)}
              >
                Edit contribution
              </Button>
            )}
          </div>
        ) : (
          <p role="alert">Could not read contribution settings. Check them on this computer.</p>
        )}
        {draft?.limits && (
          <Dialog open onOpenChange={() => edit(null)}>
            <Editor
              name={network}
              limits={draft.limits}
              recommended={draft.recommended}
              storedBytes={draft.storedBytes}
              cancel={() => edit(null)}
              save={
                save
                  ? (next) => {
                      save({ Edit: changes(draft.limits!, next) });
                      edit(null);
                    }
                  : undefined
              }
            />
          </Dialog>
        )}
      </InspectorSection>
      <InspectorSection title={`Active crawls · ${info.activeCrawls}`}>
        {info.patterns.map((pattern, i) => (
          <p key={i} className="font-mono text-xs break-all select-text">
            {pattern}
          </p>
        ))}
        {info.activeCrawls > info.patterns.length && <p>Showing the first {info.patterns.length}.</p>}
      </InspectorSection>
      <RecentLogs logs={info.logs} />
    </>
  );
}

export function RecentLogs({ logs }: { logs: PeerDetails["logs"] }) {
  return (
    <InspectorSection title="Recent logs · newest first">
      {logs == null ? (
        <p>Could not read logs.</p>
      ) : !logs.length ? (
        <p>No recent entries.</p>
      ) : (
        logs.map((line, i) => <Entry key={line + i} line={line} />)
      )}
    </InspectorSection>
  );
}

function Entry({ line }: { line: string }) {
  let label: ReactNode;
  try {
    const fields = JSON.parse(line);
    label = <><Timestamp value={String(fields.timestamp)} exact /> · {String(fields.level)} · {String(fields.message)}</>;
  } catch {
    label = "Unreadable log entry";
  }
  return (
    <details className="text-xs break-all select-text">
      <summary>{label}</summary>
      <pre className="mt-1 whitespace-pre-wrap">{line}</pre>
    </details>
  );
}
