export function FormError({ error }: { error: Error | null }) {
  if (!error) return null;
  return (
    <p role="alert" className="text-xs text-destructive-foreground">
      {error.message}
    </p>
  );
}
