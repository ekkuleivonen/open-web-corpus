const numberFormat = new Intl.NumberFormat("en");

export function formatNumber(value: number) {
  return numberFormat.format(value);
}

export function formatTime(millis: number) {
  const time = new Date(millis);
  const pad = (part: number) => String(part).padStart(2, "0");
  return `${time.getFullYear()}-${pad(time.getMonth() + 1)}-${pad(time.getDate())} ${pad(time.getHours())}:${pad(time.getMinutes())}`;
}

export function count(value: number, one: string, many = `${one}s`) {
  return `${formatNumber(value)} ${value === 1 ? one : many}`;
}
