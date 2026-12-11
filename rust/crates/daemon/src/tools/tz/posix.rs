//! The POSIX rule in a TZif footer describes transitions after the table ends.

use chrono::{DateTime, Datelike, Days, FixedOffset, NaiveDate, Utc};

pub(super) struct PosixRule {
    standard: FixedOffset,
    daylight: Option<Daylight>,
}

struct Daylight {
    offset: FixedOffset,
    start: Transition,
    end: Transition,
}

struct Transition {
    date: DateRule,
    seconds: i32,
}

enum DateRule {
    JulianNoLeap(u32),
    Julian(u32),
    Week {
        month: u32,
        week: u32,
        sunday_based_day: u32,
    },
}

impl PosixRule {
    pub(super) fn parse(value: &str) -> Option<Self> {
        let mut cursor = Cursor(value);
        cursor.designation()?;
        // POSIX offsets count west from UTC.
        let standard = FixedOffset::west_opt(cursor.clock(24)?)?;
        if cursor.0.is_empty() {
            return Some(Self {
                standard,
                daylight: None,
            });
        }
        cursor.designation()?;
        let offset = if cursor.0.starts_with(',') {
            FixedOffset::east_opt(standard.local_minus_utc() + 3600)?
        } else {
            FixedOffset::west_opt(cursor.clock(24)?)?
        };
        cursor.take(",")?;
        let start = cursor.transition()?;
        cursor.take(",")?;
        let end = cursor.transition()?;
        cursor.0.is_empty().then_some(Self {
            standard,
            daylight: Some(Daylight { offset, start, end }),
        })
    }

    pub(super) fn offsets(&self) -> impl Iterator<Item = FixedOffset> {
        std::iter::once(self.standard).chain(self.daylight.as_ref().map(|rule| rule.offset))
    }

    pub(super) fn offset_at(&self, utc: DateTime<Utc>) -> FixedOffset {
        let Some(rule) = &self.daylight else {
            return self.standard;
        };
        let tick = utc.timestamp();
        // A signed transition clock can put a rule for one year in the adjacent UTC year.
        let year = utc.year();
        let latest = (year - 1..=year + 1)
            .flat_map(|year| {
                [
                    rule.start
                        .utc_seconds(year, self.standard)
                        .map(|tick| (tick, true)),
                    rule.end
                        .utc_seconds(year, rule.offset)
                        .map(|tick| (tick, false)),
                ]
            })
            .flatten()
            .filter(|&(transition, _)| transition <= tick)
            .max();
        if matches!(latest, Some((_, true))) {
            rule.offset
        } else {
            self.standard
        }
    }
}

impl Transition {
    fn utc_seconds(&self, year: i32, before: FixedOffset) -> Option<i64> {
        let date = match self.date {
            DateRule::JulianNoLeap(day) => {
                let leap = NaiveDate::from_ymd_opt(year, 2, 29).is_some();
                let day = day + u32::from(leap && day >= 60);
                NaiveDate::from_yo_opt(year, day)?
            }
            DateRule::Julian(day) => {
                NaiveDate::from_yo_opt(year, 1)?.checked_add_days(Days::new(day.into()))?
            }
            DateRule::Week {
                month,
                week,
                sunday_based_day,
            } => {
                let first = NaiveDate::from_ymd_opt(year, month, 1)?;
                let first_day = first.weekday().num_days_from_sunday();
                let day = 1 + (7 + sunday_based_day - first_day) % 7 + 7 * (week - 1);
                NaiveDate::from_ymd_opt(year, month, day)
                    .or_else(|| NaiveDate::from_ymd_opt(year, month, day - 7))?
            }
        };
        Some(
            date.and_hms_opt(0, 0, 0)?.and_utc().timestamp() + i64::from(self.seconds)
                - i64::from(before.local_minus_utc()),
        )
    }
}

struct Cursor<'a>(&'a str);

impl Cursor<'_> {
    fn take(&mut self, prefix: &str) -> Option<()> {
        self.0 = self.0.strip_prefix(prefix)?;
        Some(())
    }

    fn number(&mut self, min: u32, max: u32) -> Option<u32> {
        let digits = self.0.bytes().take_while(u8::is_ascii_digit).count();
        let (number, rest) = self.0.split_at(digits);
        let value = number.parse().ok()?;
        self.0 = rest;
        (min..=max).contains(&value).then_some(value)
    }

    fn designation(&mut self) -> Option<()> {
        if self.take("<").is_some() {
            let (name, rest) = self.0.split_once('>')?;
            self.0 = rest;
            return (name.len() >= 3
                && name
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'-')))
            .then_some(());
        }
        let len = self.0.bytes().take_while(u8::is_ascii_alphabetic).count();
        self.0 = &self.0[len..];
        (len >= 3).then_some(())
    }

    fn clock(&mut self, max_hours: u32) -> Option<i32> {
        let sign = if self.take("-").is_some() {
            -1
        } else {
            self.take("+");
            1
        };
        let hours = self.number(0, max_hours)?;
        let mut seconds = hours * 3600;
        if self.take(":").is_some() {
            seconds += self.number(0, 59)? * 60;
            if self.take(":").is_some() {
                seconds += self.number(0, 59)?;
            }
        }
        Some(sign * seconds as i32)
    }

    fn transition(&mut self) -> Option<Transition> {
        let date = if self.take("M").is_some() {
            let month = self.number(1, 12)?;
            self.take(".")?;
            let week = self.number(1, 5)?;
            self.take(".")?;
            let sunday_based_day = self.number(0, 6)?;
            DateRule::Week {
                month,
                week,
                sunday_based_day,
            }
        } else if self.take("J").is_some() {
            DateRule::JulianNoLeap(self.number(1, 365)?)
        } else {
            DateRule::Julian(self.number(0, 365)?)
        };
        let seconds = if self.take("/").is_some() {
            self.clock(167)?
        } else {
            7200
        };
        Some(Transition { date, seconds })
    }
}
