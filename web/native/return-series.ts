/** Presentation series built from committed NAVs; never synthesize trading days. */
export type Point = { date: string; value: number | null };
export type Equity = {
  date: string;
  net_value: string | number;
  benchmark_net_value?: string | number | null;
};
export type Period = 'day' | 'week' | 'month' | 'year';
export function histogram(points: Point[], bins = 12) {
  const values = points.flatMap((p) =>
    p.value !== null && Number.isFinite(p.value) ? [p.value] : [],
  );
  if (!values.length) return [];
  const min = Math.min(...values),
    max = Math.max(...values),
    padding = Math.max((max - min) * 0.05, 0.0005),
    low = min - padding,
    width = (max - min + 2 * padding) / bins;
  const result = Array.from({ length: bins }, (_, i) => ({
    from: low + i * width,
    to: low + (i + 1) * width,
    count: 0,
  }));
  for (const v of values)
    result[Math.min(bins - 1, Math.max(0, Math.floor((v - low) / width)))].count++;
  return result;
}
export function isoWeek(date: string) {
  const d = new Date(date + 'T00:00:00Z');
  d.setUTCDate(d.getUTCDate() + 4 - (d.getUTCDay() || 7));
  const year = d.getUTCFullYear();
  return {
    year,
    week: Math.ceil(((d.getTime() - Date.UTC(year, 0, 1)) / 86400000 + 1) / 7),
  };
}
