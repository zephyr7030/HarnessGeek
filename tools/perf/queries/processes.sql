-- HarnessGeek processes and the App's WebView: lifetime, CPU time and how often they ran.
select
  p.pid,
  p.name,
  round((p.start_ts - (select start_ts from trace_bounds)) / 1e6) as start_ms,
  round((p.end_ts - (select start_ts from trace_bounds)) / 1e6) as end_ms,
  round(coalesce(sum(s.dur), 0) / 1e6, 1) as cpu_ms,
  count(s.ts) as slices
from process p
left join thread t using (upid)
left join sched s using (utid)
where p.name like '%harnessgeek%' or p.name like '%sandboxed_process%'
group by p.upid
order by start_ms;
