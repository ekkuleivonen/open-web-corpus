const numberFormat = new Intl.NumberFormat("en");

export function formatNumber(value: number) {
  return numberFormat.format(value);
}

export function count(value: number, one: string, many = `${one}s`) {
  return `${formatNumber(value)} ${value === 1 ? one : many}`;
}
