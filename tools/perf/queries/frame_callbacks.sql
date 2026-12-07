-- Choreographer callbacks on the App's main thread: "animation" without "traversal" means
-- something asks for every vsync without drawing (the hidden-WebView loop fixed in b17b867).
select s.name, count(*) as n, round(sum(s.dur) / 1e6, 1) as total_ms
from slice s
join thread_track tt on s.track_id = tt.id
join thread t using (utid)
join process p using (upid)
where p.name like 'com.harnessgeek%' and t.tid = p.pid
  and s.name in ('animation', 'traversal', 'Choreographer#scheduleVsyncLocked')
group by s.name
order by n desc;
