import { Input } from "@/components/ui/input";

export function NetworkName({ name, setName }: { name: string; setName: (name: string) => void }) {
  return (
    <label className="block space-y-1.5 text-[13px]">
      <span>Network name</span>
      <Input
        autoFocus
        required
        autoComplete="off"
        value={name}
        onChange={(event) => setName(event.target.value)}
      />
      <span className="block text-muted-foreground">People you invite will see this name. You can change it until another computer joins.</span>
    </label>
  );
}
