//! Expand one DTSTART and RRULE in the automation's time zone.

mod parse;

#[cfg(unix)]
use super::tz;
use super::tz::Zone;
#[cfg(unix)]
use crate::error::ToolError;
use chrono::{
    DateTime, Datelike, Days, Months, NaiveDate, NaiveDateTime, NaiveTime, Timelike, Utc, Weekday,
};

const RRULE_SEARCH_LIMIT: u32 = 1_000_000;
const EMPTY_PERIOD_LIMIT: u32 = 100_000;

#[derive(Clone, Copy, Eq, Ord, PartialEq, PartialOrd)]
enum Frequency {
    Year,
    Month,
    Week,
    Day,
    Hour,
    Minute,
    Second,
}

struct Rule {
    frequency: Frequency,
    interval: u16,
    count: u32,
    until: Option<DateTime<Utc>>,
    week_start: Weekday,
    positions: Vec<i32>,
    months: Vec<i32>,
    month_days: Vec<i32>,
    year_days: Vec<i32>,
    weeks: Vec<i32>,
    weekdays: Vec<Weekday>,
    ordinal_days: Vec<(Weekday, i32)>,
    hours: Vec<i32>,
    minutes: Vec<i32>,
    seconds: Vec<i32>,
}

#[cfg(unix)]
pub(super) fn occurrence_after(
    rule: &str,
    timezone: &str,
    instant: DateTime<Utc>,
) -> Result<Option<DateTime<Utc>>, ToolError> {
    let zone = tz::zone(timezone)?;
    let invalid = || ToolError::invalid("Automation RRULE is invalid");
    let normalized = rule.replace("\r\n", "\n");
    let (start, rule) = normalized.split_once('\n').ok_or_else(invalid)?;
    let start = start.strip_prefix("DTSTART:").ok_or_else(invalid)?;
    let rule = rule.strip_prefix("RRULE:").ok_or_else(invalid)?;
    if start.len() != 15
        || !start.bytes().enumerate().all(|(i, b)| {
            if i == 8 {
                b == b'T'
            } else {
                b.is_ascii_digit()
            }
        })
        || rule.is_empty()
        || rule.contains(['\n', '\r'])
    {
        return Err(invalid());
    }
    let start = NaiveDateTime::parse_from_str(start, "%Y%m%dT%H%M%S").map_err(|_| invalid())?;
    let utc = match zone.local_to_utc(start) {
        chrono::LocalResult::Single(utc) => utc,
        chrono::LocalResult::Ambiguous(_, _) => return Err(invalid()),
        chrono::LocalResult::None => {
            return Err(ToolError::invalid(
                "Automation RRULE DTSTART does not exist in its timezone",
            ));
        }
    };
    let rule = Rule::parse(rule, start, utc).ok_or_else(invalid)?;
    let mut result = None;
    rule.scan(&zone, start, utc, |date| {
        if date > instant {
            result = Some(date);
        }
        result.is_some()
    });
    Ok(result)
}

impl Rule {
    fn scan(
        &self,
        zone: &Zone,
        start: NaiveDateTime,
        start_utc: DateTime<Utc>,
        mut stop: impl FnMut(DateTime<Utc>) -> bool,
    ) {
        let mut remaining = self.count.min(RRULE_SEARCH_LIMIT);
        if remaining == 0 || self.interval == 0 {
            return;
        }
        let mut period = start;
        let mut empty = 0;
        while empty < EMPTY_PERIOD_LIMIT - 1 {
            let dates = self.dates(period.date());
            let times = self.times(period.time());
            empty += 1;
            let mut emit = |date: DateTime<Utc>| {
                if self.until.is_some_and(|until| date > until) {
                    return true;
                }
                if date < start_utc {
                    return false;
                }
                empty = 0;
                remaining -= 1;
                stop(date) || remaining == 0
            };
            let to_utc = |date: NaiveDate, time| local_candidate(zone, date.and_time(time));
            if self.positions.is_empty() {
                for &date in &dates {
                    for &time in &times {
                        if to_utc(date, time).is_some_and(&mut emit) {
                            return;
                        }
                    }
                }
            } else if !times.is_empty() {
                let len = (dates.len() * times.len()) as i32;
                let mut selected: Vec<_> = self
                    .positions
                    .iter()
                    .filter_map(|&position| {
                        let index = if position < 0 {
                            len + position
                        } else {
                            position - 1
                        };
                        let index = usize::try_from(index).ok()?;
                        to_utc(*dates.get(index / times.len())?, times[index % times.len()])
                    })
                    .collect();
                selected.sort_unstable();
                selected.dedup();
                if selected.into_iter().any(emit) {
                    return;
                }
            }
            let Some(next) = self.advance(period, dates.is_empty()) else {
                break;
            };
            period = next;
        }
    }

    fn dates(&self, cursor: NaiveDate) -> Vec<NaiveDate> {
        let (first, len) = match self.frequency {
            Frequency::Year => (
                NaiveDate::from_yo_opt(cursor.year(), 1).expect("cursor year"),
                year_days(cursor.year()),
            ),
            Frequency::Month => (
                cursor.with_day(1).expect("first of month"),
                month_days(cursor),
            ),
            Frequency::Week => (cursor, 7 - days_from(cursor.weekday(), self.week_start)),
            _ => (cursor, 1),
        };
        (0..len)
            .filter_map(|i| first.checked_add_days(Days::new(i.into())))
            .filter(|&date| self.accept_date(date))
            .collect()
    }

    fn accept_date(&self, date: NaiveDate) -> bool {
        if !matches(&self.months, date.month())
            || !matches_position(&self.month_days, date.day(), month_days(date))
            || !matches_position(&self.year_days, date.ordinal(), year_days(date.year()))
            || (!self.weekdays.is_empty() && !self.weekdays.contains(&date.weekday()))
        {
            return false;
        }
        if !self.weeks.is_empty() && !matches_week(&self.weeks, self.week_start, date) {
            return false;
        }
        if !self.ordinal_days.is_empty() && self.frequency <= Frequency::Month {
            let per_year = self.frequency == Frequency::Year && self.months.is_empty();
            let (day, len) = if per_year {
                (date.ordinal(), year_days(date.year()))
            } else {
                (date.day(), month_days(date))
            };
            let nth = ((day - 1) / 7 + 1) as i32;
            let last = -(((len - day) / 7 + 1) as i32);
            return self.ordinal_days.iter().any(|&(weekday, number)| {
                date.weekday() == weekday && (number == nth || number == last)
            });
        }
        true
    }

    fn times(&self, cursor: NaiveTime) -> Vec<NaiveTime> {
        let hour = [cursor.hour() as i32];
        let minute = [cursor.minute() as i32];
        let second = [cursor.second() as i32];
        let values = |unit, fixed, allowed| {
            if self.frequency >= unit {
                fixed
            } else {
                allowed
            }
        };
        if (self.frequency >= Frequency::Hour && !matches(&self.hours, cursor.hour()))
            || (self.frequency >= Frequency::Minute && !matches(&self.minutes, cursor.minute()))
            || (self.frequency >= Frequency::Second && !matches(&self.seconds, cursor.second()))
        {
            return Vec::new();
        }
        let hours = values(Frequency::Hour, &hour[..], &self.hours[..]);
        let minutes = values(Frequency::Minute, &minute[..], &self.minutes[..]);
        let seconds = values(Frequency::Second, &second[..], &self.seconds[..]);
        hours
            .iter()
            .flat_map(|&h| {
                minutes.iter().flat_map(move |&m| {
                    seconds
                        .iter()
                        .filter_map(move |&s| NaiveTime::from_hms_opt(h as u32, m as u32, s as u32))
                })
            })
            .collect()
    }

    fn advance(&self, cursor: NaiveDateTime, empty_day: bool) -> Option<NaiveDateTime> {
        let interval = u32::from(self.interval);
        let date = cursor.date();
        let next = match self.frequency {
            Frequency::Year => date
                .with_day(1)?
                .with_month(1)?
                .checked_add_months(Months::new(interval * 12))?
                .and_time(cursor.time()),
            Frequency::Month => date
                .with_day(1)?
                .checked_add_months(Months::new(interval))?
                .and_time(cursor.time()),
            Frequency::Week => date
                .checked_add_days(Days::new(u64::from(
                    interval * 7 - days_from(date.weekday(), self.week_start),
                )))?
                .and_time(cursor.time()),
            Frequency::Day => date
                .checked_add_days(Days::new(interval.into()))?
                .and_time(cursor.time()),
            Frequency::Hour | Frequency::Minute | Frequency::Second => {
                self.advance_clock(cursor, empty_day)?
            }
        };
        (next.year() <= 10_000).then_some(next)
    }

    fn advance_clock(&self, cursor: NaiveDateTime, empty_day: bool) -> Option<NaiveDateTime> {
        let field = match self.frequency {
            Frequency::Hour => 0,
            Frequency::Minute => 1,
            Frequency::Second => 2,
            _ => unreachable!(),
        };
        let mut clock = [cursor.hour(), cursor.minute(), cursor.second()];
        let mut days = 0;
        self.move_clock(
            &mut clock,
            &mut days,
            field,
            self.interval.into(),
            empty_day,
        )?;
        cursor
            .date()
            .checked_add_days(Days::new(days))?
            .and_hms_opt(clock[0], clock[1], clock[2])
    }

    // Resolve filters at each carry, so a seconds rule crossing a minute advances through
    // eligible minutes before checking the second again.
    fn move_clock(
        &self,
        clock: &mut [u32; 3],
        days: &mut u64,
        field: usize,
        stride: u32,
        empty_day: bool,
    ) -> Option<()> {
        const RADIX: [u32; 3] = [24, 60, 60];
        const SECONDS: [u32; 3] = [3600, 60, 1];
        let filters = [&self.hours, &self.minutes, &self.seconds];
        let mut step = stride;
        if empty_day {
            let now: u32 = clock[..=field]
                .iter()
                .zip(SECONDS)
                .map(|(value, seconds)| value * seconds)
                .sum();
            step += ((86_399 - now) / SECONDS[field] / stride) * stride;
        }
        for _ in 0..86_400 / SECONDS[field] {
            let next = clock[field] + step;
            clock[field] = next % RADIX[field];
            let carry = next / RADIX[field];
            if carry != 0 {
                if field == 0 {
                    *days += u64::from(carry);
                } else {
                    self.move_clock(clock, days, field - 1, carry, empty_day)?;
                }
            }
            if filters[..=field]
                .iter()
                .zip(clock.iter())
                .all(|(filter, &value)| matches(filter, value))
            {
                return Some(());
            }
            step = stride;
        }
        None
    }
}

fn local_candidate(zone: &Zone, local: NaiveDateTime) -> Option<DateTime<Utc>> {
    zone.local_to_utc(local).single().or_else(|| {
        // The previous iterator counts from local midnight when the requested wall time is
        // ambiguous or missing. A DTSTART itself still has to map to a unique instant.
        let midnight = local.date().and_hms_opt(0, 0, 0)?;
        zone.local_to_utc(midnight)
            .single()?
            .checked_add_signed(local - midnight)
    })
}

fn matches(values: &[i32], value: u32) -> bool {
    values.is_empty() || values.contains(&(value as i32))
}

fn matches_position(values: &[i32], position: u32, len: u32) -> bool {
    matches(values, position) || values.contains(&(position as i32 - len as i32 - 1))
}

fn days_from(day: Weekday, start: Weekday) -> u32 {
    (day.num_days_from_monday() + 7 - start.num_days_from_monday()) % 7
}

fn month_days(date: NaiveDate) -> u32 {
    let first = date.with_day(1).expect("first of month");
    first
        .checked_add_months(Months::new(1))
        .map_or(31, |next| (next - first).num_days() as u32)
}

fn year_days(year: i32) -> u32 {
    if NaiveDate::from_ymd_opt(year, 2, 29).is_some() {
        366
    } else {
        365
    }
}

fn first_week(year: i32, start: Weekday) -> NaiveDate {
    let fourth = NaiveDate::from_ymd_opt(year, 1, 4).expect("bounded recurrence year");
    fourth - Days::new(days_from(fourth.weekday(), start).into())
}

fn matches_week(weeks: &[i32], start: Weekday, date: NaiveDate) -> bool {
    let year = date.year();
    let first = first_week(year, start);
    let next = first_week(year + 1, start);
    if date < first {
        return weeks.contains(&-1)
            || weeks.contains(&(((first - first_week(year - 1, start)).num_days() / 7) as i32));
    }
    if date >= next {
        return weeks.contains(&1);
    }
    let position = ((date - first).num_days() / 7 + 1) as u32;
    matches_position(weeks, position, ((next - first).num_days() / 7) as u32)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn compare(start: &str, rule: &str, name: &str, zone: &Zone) {
        let text = format!("DTSTART;TZID={name}:{start}\nRRULE:{rule}");
        let reference = text.parse::<::rrule::RRuleSet>();
        let start = NaiveDateTime::parse_from_str(start, "%Y%m%dT%H%M%S").unwrap();
        let ours = zone
            .local_to_utc(start)
            .single()
            .and_then(|utc| Some((utc, Rule::parse(rule, start, utc)?)));
        match (reference, ours) {
            (Ok(reference), Some((utc, rule))) => {
                let mut got = Vec::new();
                rule.scan(zone, start, utc, |date| {
                    got.push(date);
                    got.len() == 32
                });
                let expected: Vec<_> = (&reference.limit())
                    .into_iter()
                    .take(32)
                    .map(|date| date.to_utc())
                    .collect();
                assert_eq!(got, expected, "{text}");
            }
            (Err(_), None) => {}
            (reference, ours) => panic!(
                "{text}: reference accepted={}, ours accepted={}",
                reference.is_ok(),
                ours.is_some()
            ),
        }
    }

    #[test]
    fn calendar_rules_match_the_reference() {
        let utc = Zone::test_rule("UTC0");
        for (start, rule) in [
            (
                "20240228T152030",
                "FREQ=YEARLY;BYMONTH=2,4,9;BYMONTHDAY=-2,-1,1;BYHOUR=8,12;BYSETPOS=-1,1",
            ),
            (
                "20240228T152030",
                "FREQ=YEARLY;BYYEARDAY=-1,60,224;INTERVAL=3",
            ),
            (
                "20261229T152030",
                "FREQ=YEARLY;BYWEEKNO=1,-1;BYDAY=MO,SU;WKST=SU",
            ),
            ("20260202T152030", "FREQ=YEARLY;BYDAY=2MO,-1SU"),
            ("20260202T152030", "FREQ=YEARLY;BYDAY=-1SU;BYMONTH=3,10"),
            ("20260131T152030", "FREQ=MONTHLY"),
            (
                "20260131T152030",
                "FREQ=MONTHLY;BYDAY=MO,TU,WE,TH,FR;BYSETPOS=-1;COUNT=10",
            ),
            (
                "20260204T152030",
                "FREQ=WEEKLY;BYDAY=MO,SA,SU;WKST=SU;INTERVAL=2;BYMINUTE=0,14",
            ),
            (
                "20260204T152030",
                "FREQ=DAILY;BYMONTH=2;BYHOUR=7,14;BYMINUTE=13;BYSECOND=4,8;UNTIL=20260207T071308Z",
            ),
            (
                "20260204T152030",
                "FREQ=HOURLY;INTERVAL=5;BYHOUR=1,2,3;BYMINUTE=20,50;BYSECOND=18",
            ),
            (
                "20260204T152030",
                "FREQ=MINUTELY;INTERVAL=7;BYHOUR=0,8,16;BYSECOND=0,30",
            ),
            (
                "20260204T152030",
                "FREQ=SECONDLY;INTERVAL=13;BYMINUTE=10,25;BYSECOND=10,42",
            ),
            ("20260204T152030", "FREQ=DAILY;COUNT=0"),
            ("20260204T152030", "FREQ=DAILY;INTERVAL=0"),
            ("20260204T152030", "freq=DAILY;interval=3;BYWEEKDAY=MO;"),
            ("20260204T152030", "FREQ=WEEKLY;BYMONTHDAY=1"),
            ("20260204T152030", "FREQ=DAILY;BYWEEKNO=1"),
            ("20260204T152030", "FREQ=MONTHLY;BYYEARDAY=60"),
            ("20260204T152030", "FREQ=DAILY;BYSECOND=60"),
        ] {
            compare(start, rule, "UTC", &utc);
        }
    }

    #[test]
    fn rules_cross_daylight_gaps_and_overlaps_like_the_reference() {
        for (name, footer, dates) in [
            (
                "America/New_York",
                "EST5EDT,M3.2.0,M11.1.0",
                ["20260307", "20261031", "20260308"],
            ),
            (
                "Europe/Berlin",
                "CET-1CEST,M3.5.0,M10.5.0/3",
                ["20260328", "20261024", "20260329"],
            ),
        ] {
            let zone = Zone::test_rule(footer);
            for date in dates {
                for (time, rule) in [
                    ("T000000", "FREQ=HOURLY;BYMINUTE=30"),
                    ("T010000", "FREQ=DAILY;BYHOUR=1,2,3;BYMINUTE=30"),
                    ("T023000", "FREQ=DAILY"),
                ] {
                    compare(&format!("{date}{time}"), rule, name, &zone);
                }
            }
        }
    }

    #[test]
    fn boundary_values_match_the_reference_at_every_frequency() {
        let utc = Zone::test_rule("UTC0");
        let parts = [
            "BYDAY=0MO", "BYDAY=+1MO", "BYDAY=-0MO", "BYDAY=99999MO", "BYDAY=XMO", "BYDAY=mo,2tu",
            "BYDAY=5FR", "BYDAY=-4FR", "BYDAY=6FR", "BYDAY=-5FR", "BYDAY=53MO", "BYDAY=-52MO",
            "BYDAY=54MO", "BYDAY=-53MO", "BYDAY=8SU", "BYDAY=-7SU", "BYDAY=9SU", "BYDAY=-8SU",
            "BYDAY=4TH", "BYDAY=-3TH", "BYDAY=10SA", "BYDAY=-9SA", "BYDAY=",
            "BYMONTHDAY=0", "BYMONTHDAY=31", "BYMONTHDAY=-31", "BYMONTHDAY=32", "BYMONTHDAY=-32",
            "BYMONTHDAY=-1", "BYMONTHDAY=1,-1", "BYMONTHDAY=-28,-29", "BYMONTHDAY=0,-2",
            "BYYEARDAY=0", "BYYEARDAY=366", "BYYEARDAY=-366", "BYYEARDAY=367",
            "BYWEEKNO=0", "BYWEEKNO=53", "BYWEEKNO=-53", "BYWEEKNO=54",
            "BYMONTH=0", "BYMONTH=12", "BYMONTH=13",
            "BYHOUR=23", "BYHOUR=24", "BYMINUTE=59", "BYMINUTE=60", "BYSECOND=59", "BYSECOND=60",
            "BYSETPOS=0", "BYSETPOS=1", "BYSETPOS=-1", "BYSETPOS=366", "BYSETPOS=-366", "BYSETPOS=367",
            "WKST=SU", "WKST=su", "WKST=XX", "INTERVAL=1", "COUNT=1",
        ];
        let mut differing = Vec::new();
        for frequency in ["YEARLY", "MONTHLY", "WEEKLY", "DAILY", "HOURLY", "MINUTELY"] {
            for part in parts {
                let rule = format!("FREQ={frequency};{part};COUNT=8");
                let compared = std::panic::catch_unwind(|| {
                    compare("20240228T152030", &rule, "UTC", &utc);
                });
                if compared.is_err() {
                    differing.push(rule);
                }
            }
        }
        assert!(differing.is_empty(), "{differing:#?}");
    }

    #[test]
    fn generated_rules_match_the_first_32_occurrences() {
        let mut seed = 0x12345678_u32;
        let mut draw = |limit| {
            seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
            (seed >> 8) % limit
        };
        let weekdays = ["MO", "TU", "WE", "TH", "FR", "SA", "SU"];
        for (name, footer) in [
            ("UTC", "UTC0"),
            ("America/New_York", "EST5EDT,M3.2.0,M11.1.0"),
            ("Europe/Berlin", "CET-1CEST,M3.5.0,M10.5.0/3"),
        ] {
            let zone = Zone::test_rule(footer);
            for _ in 0..96 {
                let year = 2021 + draw(8);
                let month = 1 + draw(12);
                let day = 1 + draw(28);
                let hour = 3 + draw(20);
                let interval = 1 + draw(4);
                let count = 1 + draw(16);
                let weekday = weekdays[draw(7) as usize];
                let wkst = weekdays[draw(7) as usize];
                let spec = match draw(11) {
                    0 => format!(
                        "FREQ=YEARLY;BYMONTH={month};BYDAY=-{n}{weekday}",
                        n = 1 + draw(4)
                    ),
                    1 => format!(
                        "FREQ=YEARLY;BYWEEKNO={week},-1;BYDAY={weekday};WKST={wkst}",
                        week = 1 + draw(52)
                    ),
                    2 => format!(
                        "FREQ=YEARLY;BYYEARDAY={first},-{last}",
                        first = 1 + draw(366),
                        last = 1 + draw(366)
                    ),
                    3 => format!(
                        "FREQ=MONTHLY;BYMONTHDAY={day},-1;BYSETPOS={pos};BYHOUR=6,18",
                        pos = 1 + draw(2)
                    ),
                    4 => format!("FREQ=MONTHLY;BYDAY={weekday};BYSETPOS=-1;BYMINUTE=19,41"),
                    5 => format!("FREQ=WEEKLY;WKST={wkst};BYDAY={weekday},WE;BYHOUR={hour},3"),
                    6 => format!(
                        "FREQ=DAILY;BYHOUR={hour};BYMINUTE=10,20,30;BYSECOND=3,33;BYSETPOS=-1,2"
                    ),
                    7 => format!("FREQ=HOURLY;BYHOUR={hour},0;BYMINUTE=10,45"),
                    8 => format!("FREQ=MINUTELY;BYHOUR={hour},12;BYMINUTE=10,30,42;BYSECOND=10,20"),
                    9 => "FREQ=SECONDLY;BYMINUTE=31,36;BYSECOND=17,38".into(),
                    _ => format!("FREQ=DAILY;UNTIL={year2}0101T123456Z", year2 = year + 1),
                };
                let start = format!("{year}{month:02}{day:02}T{hour:02}1709");
                compare(
                    &start,
                    &format!("{spec};INTERVAL={interval};COUNT={count}"),
                    name,
                    &zone,
                );
            }
        }
    }
}
