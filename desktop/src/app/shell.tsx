import { Outlet } from "@tanstack/react-router";
import { Sidebar } from "./sidebar";

export function Shell() {
  return (
    <div className="flex h-screen overflow-hidden bg-background text-foreground">
      <Sidebar />
      <main className="flex min-w-0 flex-1 flex-col">
        <Outlet />
      </main>
    </div>
  );
}
