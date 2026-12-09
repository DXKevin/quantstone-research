export type Experiment = {
  name?: string;
  notes?: string;
  parameter_summary?: { label: string; display: string | number }[];
};
export function experimentSummary(e?: Experiment): string {
  return e?.parameter_summary?.map((p) => `${p.label}：${p.display}`).join(' · ') || '';
}
export function reportName(job: { experiment?: Experiment; artifact?: { project?: { name?: string } }; report_metadata?: { name?: string }; id?: string }): string {
  return job.experiment?.name || job.artifact?.project?.name || job.report_metadata?.name || job.id || '回测报告';
}
