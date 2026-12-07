-- Peak resident and anonymous memory (MB) of HarnessGeek processes and the WebView renderer.
select p.name, t.name as counter, round(max(c.value) / 1048576, 1) as peak_mb
from counter c
join process_counter_track t on c.track_id = t.id
join process p using (upid)
where (p.name like '%harnessgeek%' or p.name like '%sandboxed_process%')
  and t.name in ('mem.rss', 'mem.rss.anon')
group by p.upid, t.name
order by p.name, t.name;
