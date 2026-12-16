import { useRouterState } from "@tanstack/react-router";
import { ChevronLeft, Clock, FileText, Globe } from "lucide-react";
import { type ReactNode, useLayoutEffect, useRef, useState } from "react";
import { Timestamp } from "@/components/timestamp";
import { Screen } from "@/components/layout/screen";
import type { Scope } from "@/lib/control";
import { Elements } from "./elements";
import { History, Pages } from "./pages";
import { Lookup } from "./reads";
import { Sites } from "./sites";
import type { Capture } from "./sql";

const layers = ["Sites", "Pages", "Captures", "Elements"];
const icons = [Globe, FileText, Clock];

export function ExploreScreen({ scope }: { scope: Scope }) {
  const visible = useRouterState({ select: (state) => state.location.pathname === "/explore" });
  const [layer, move] = useState(0);
  const [search, setSearch] = useState({ term: "", id: 0 });
  const [site, setSite] = useState<string | null>(null);
  const [url, setUrl] = useState<string | null>(null);
  const [item, setItem] = useState<Capture | null>(null);
  const current = useRef<HTMLElement>(null);

  useLayoutEffect(() => {
    const pane = current.current;
    if (visible && pane) {
      const selected = pane.querySelector<HTMLElement>('button[aria-pressed="true"]:not([data-slot])');
      (selected ?? pane.querySelector("input") ?? pane).focus({ preventScroll: true });
    }
  }, [visible, layer]);

  function find(term: string) {
    setSearch({ term, id: search.id + 1 });
    setSite(null);
    setUrl(null);
    setItem(null);
  }

  function pages(name: string) {
    if (name !== site) {
      setSite(name);
      setUrl(null);
      setItem(null);
    }
    move(1);
  }

  function history(page: string) {
    if (url !== page) {
      setUrl(page);
      setItem(null);
    }
    move(2);
  }

  function pane(index: number, title: string, children: ReactNode) {
    const active = index === layer;
    const shift = active ? "translate-x-0" : index > layer ? "translate-x-full" : "-translate-x-full";
    const enter = active && index > 0 ? "motion-safe:starting:translate-x-full" : "";
    return (
      <section key={index === 3 ? item?.id : title} aria-label={layers[index]} inert={!active} tabIndex={-1} ref={active ? current : null}
        style={{ left: `${index * 2}rem` }}
        className={`absolute inset-y-0 right-0 ${active ? "overflow-auto" : "overflow-hidden"} bg-background p-4 outline-none motion-safe:transition-transform motion-safe:duration-300 ${enter} ${shift}`}>
        <div className="flex min-h-full flex-col">
          {(index === 1 || index === 2) && <h2 className="mb-1 font-mono text-xs font-medium wrap-anywhere select-text">{title}</h2>}
          <Lookup.Provider value={{ scope, search: search.id, visible: active && visible }}>
            {children}
          </Lookup.Provider>
        </div>
      </section>
    );
  }

  return (
    <div hidden={!visible} className="flex min-h-0 flex-1 flex-col">
      <Screen title="Explore" subtitle={layers[layer]}>
        <div className="relative flex-1 overflow-clip" onKeyDown={(event) => {
          if (event.key === "Escape" && layer > 0) move(layer - 1);
        }}>
          {[site, url, item?.time].slice(0, layer).map((label, i) => {
            const Icon = icons[i];
            const back = `Back to ${layers[i]} · ${label}`;
            return (
              <button key={i} style={{ left: `${i * 2}rem` }} title={back} aria-label={back} onClick={() => move(i)}
                className="absolute inset-y-0 z-10 flex w-8 flex-col items-center gap-3 overflow-hidden border-r bg-panel py-3 text-[11px] hover:bg-accent focus-visible:-outline-offset-2">
                <Icon className="size-4 shrink-0" />
                <span className="min-h-0 truncate [writing-mode:vertical-rl]">
                  {layers[i]} · {i === 2 && label ? <Timestamp value={label} /> : label}
                </span>
                <ChevronLeft className="mt-auto size-4 shrink-0" />
              </button>
            );
          })}
          {pane(0, "Sites", <Sites term={search.term} search={find} selected={site} open={pages} />)}
          {site && pane(1, site, <Pages site={site} selected={url} open={history} />)}
          {site && url && pane(2, url, <History site={site} url={url} selected={item} open={(capture) => { setItem(capture); move(3); }} />)}
          {site && url && item && pane(3, "Elements", <Elements site={site} url={url} item={item} />)}
        </div>
      </Screen>
    </div>
  );
}
