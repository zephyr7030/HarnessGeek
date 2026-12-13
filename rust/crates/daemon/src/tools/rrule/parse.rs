use super::{Frequency, Rule};
use chrono::{DateTime, Datelike, NaiveDate, NaiveDateTime, Timelike, Utc, Weekday};
use std::collections::BTreeMap;

impl Rule {
    pub(super) fn parse(
        text: &str,
        start: NaiveDateTime,
        start_utc: DateTime<Utc>,
    ) -> Option<Self> {
        let mut parts = BTreeMap::new();
        for pair in text.trim_end().split(';').filter(|part| !part.is_empty()) {
            let (name, value) = pair.split_once('=')?;
            let mut name = name.to_ascii_uppercase();
            if name == "BYWEEKDAY" {
                name = "BYDAY".into();
            }
            if parts.insert(name, value).is_some() {
                return None;
            }
        }
        let frequency = match parts.remove("FREQ")?.to_ascii_uppercase().as_str() {
            "YEARLY" => Frequency::Year,
            "MONTHLY" => Frequency::Month,
            "WEEKLY" => Frequency::Week,
            "DAILY" => Frequency::Day,
            "HOURLY" => Frequency::Hour,
            "MINUTELY" => Frequency::Minute,
            "SECONDLY" => Frequency::Second,
            _ => return None,
        };
        let interval = match parts.remove("INTERVAL") {
            Some(value) => value.parse::<u16>().ok()?,
            None => 1,
        };
        let count = match parts.remove("COUNT") {
            Some(value) => value.parse::<u32>().ok()?,
            None => u32::MAX,
        };
        let until = match parts.remove("UNTIL") {
            Some(value) => {
                let value = until_utc(value)?;
                if value < start_utc {
                    return None;
                }
                Some(value)
            }
            None => None,
        };
        let week_start = match parts.remove("WKST") {
            Some(value) => weekday(value)?,
            None => Weekday::Mon,
        };
        let max_position = match frequency {
            Frequency::Year | Frequency::Day => 366,
            Frequency::Month => 31,
            Frequency::Week => 53,
            Frequency::Hour => 24,
            Frequency::Minute | Frequency::Second => 60,
        };
        let positions = numbers(parts.remove("BYSETPOS"), -max_position, max_position, false)?;
        let mut months = numbers(parts.remove("BYMONTH"), 1, 12, true)?;
        // The reference parser removes BYMONTHDAY=0 during normalization.
        let mut month_days = numbers(parts.remove("BYMONTHDAY"), -31, 31, true)?;
        month_days.retain(|&day| day != 0);
        let year_days = numbers(parts.remove("BYYEARDAY"), -366, 366, false)?;
        let weeks = numbers(parts.remove("BYWEEKNO"), -53, 53, false)?;
        // The reference parser keeps negative month days apart, where its WEEKLY check misses them.
        if (month_days.iter().any(|&day| day > 0) && frequency == Frequency::Week)
            || (!year_days.is_empty()
                && matches!(
                    frequency,
                    Frequency::Month | Frequency::Week | Frequency::Day
                ))
            || (!weeks.is_empty() && frequency != Frequency::Year)
        {
            return None;
        }
        let mut weekdays = Vec::new();
        let mut ordinal_days = Vec::new();
        if let Some(value) = parts.remove("BYDAY") {
            for day in value.split(',') {
                let split = day.len().checked_sub(2)?;
                let (number, name) = day.split_at_checked(split)?;
                let day = weekday(name)?;
                // As the reference parser does, an ordinal that is not an i16, or is 0, means
                // every such weekday.
                match number.parse::<i16>().map(i32::from) {
                    Ok(0) | Err(_) => weekdays.push(day),
                    Ok(n) if (-max_position / 7..=max_position / 7 + 1).contains(&n) => {
                        ordinal_days.push((day, n));
                    }
                    Ok(_) => return None,
                }
            }
        }
        let (mut hours, mut minutes, mut seconds) = (
            numbers(parts.remove("BYHOUR"), 0, 23, true)?,
            numbers(parts.remove("BYMINUTE"), 0, 59, true)?,
            numbers(parts.remove("BYSECOND"), 0, 59, true)?,
        );
        if !parts.is_empty() {
            return None;
        }

        if weeks.is_empty()
            && year_days.is_empty()
            && month_days.is_empty()
            && weekdays.is_empty()
            && ordinal_days.is_empty()
        {
            match frequency {
                Frequency::Year | Frequency::Month => {
                    if frequency == Frequency::Year && months.is_empty() {
                        months.push(start.month() as i32);
                    }
                    month_days.push(start.day() as i32);
                }
                Frequency::Week => weekdays.push(start.weekday()),
                _ => {}
            }
        }
        for (unit, value, list) in [
            (Frequency::Hour, start.hour(), &mut hours),
            (Frequency::Minute, start.minute(), &mut minutes),
            (Frequency::Second, start.second(), &mut seconds),
        ] {
            if frequency < unit && list.is_empty() {
                list.push(value as i32);
            }
        }
        if !positions.is_empty()
            && months.is_empty()
            && month_days.is_empty()
            && year_days.is_empty()
            && weeks.is_empty()
            && weekdays.is_empty()
            && ordinal_days.is_empty()
            && hours.is_empty()
            && minutes.is_empty()
            && seconds.is_empty()
        {
            return None;
        }
        Some(Self {
            frequency,
            interval,
            count,
            until,
            week_start,
            positions,
            months,
            month_days,
            year_days,
            weeks,
            weekdays,
            ordinal_days,
            hours,
            minutes,
            seconds,
        })
    }
}

fn weekday(value: &str) -> Option<Weekday> {
    match value.to_ascii_uppercase().as_str() {
        "MO" => Some(Weekday::Mon),
        "TU" => Some(Weekday::Tue),
        "WE" => Some(Weekday::Wed),
        "TH" => Some(Weekday::Thu),
        "FR" => Some(Weekday::Fri),
        "SA" => Some(Weekday::Sat),
        "SU" => Some(Weekday::Sun),
        _ => None,
    }
}

fn numbers(value: Option<&str>, min: i32, max: i32, zero: bool) -> Option<Vec<i32>> {
    let mut output = Vec::new();
    if let Some(value) = value {
        for value in value.split(',') {
            let value = value.parse().ok()?;
            if !(min..=max).contains(&value) || (!zero && value == 0) {
                return None;
            }
            output.push(value);
        }
        output.sort_unstable();
        output.dedup();
    }
    Some(output)
}

fn until_utc(value: &str) -> Option<DateTime<Utc>> {
    let value = value
        .strip_suffix('Z')
        .or_else(|| value.strip_suffix('z'))?;
    if value.len() == 8 {
        return Some(
            NaiveDate::parse_from_str(value, "%Y%m%d")
                .ok()?
                .and_hms_opt(0, 0, 0)?
                .and_utc(),
        );
    }
    Some(
        NaiveDateTime::parse_from_str(value, "%Y%m%dT%H%M%S")
            .ok()?
            .and_utc(),
    )
}
