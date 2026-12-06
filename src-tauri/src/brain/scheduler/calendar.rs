use chrono::{
    DateTime, Days, Duration, Local, NaiveDate, NaiveDateTime, NaiveTime, Offset, TimeZone, Utc,
};

pub(super) fn parse_local_datetime(value: &str) -> Option<NaiveDateTime> {
    ["%Y-%m-%dT%H:%M:%S", "%Y-%m-%dT%H:%M"]
        .into_iter()
        .find_map(|format| NaiveDateTime::parse_from_str(value, format).ok())
}

pub(super) fn parse_daily_start(value: &str) -> Option<(Option<NaiveDate>, NaiveTime)> {
    let value = value.trim();
    if let Some(start) = parse_local_datetime(value) {
        return Some((Some(start.date()), start.time()));
    }
    ["%H:%M:%S", "%H:%M"]
        .into_iter()
        .find_map(|format| NaiveTime::parse_from_str(value, format).ok())
        .map(|time| (None, time))
}

/// Choose the first occurrence of a repeated time. Move a skipped time by the size of the gap.
pub(super) fn resolve_local<T: TimeZone>(zone: &T, local: NaiveDateTime) -> Option<DateTime<T>> {
    if let Some(at) = zone.from_local_datetime(&local).earliest() {
        return Some(at);
    }
    let before = zone
        .offset_from_local_datetime(&local.checked_sub_days(Days::new(1))?)
        .latest()?
        .fix()
        .local_minus_utc();
    let after = zone
        .offset_from_local_datetime(&local.checked_add_days(Days::new(1))?)
        .earliest()?
        .fix()
        .local_minus_utc();
    let gap = after - before;
    if gap <= 0 {
        return None;
    }
    let shifted = local.checked_add_signed(Duration::seconds(i64::from(gap)))?;
    zone.from_local_datetime(&shifted).earliest()
}

pub(super) fn next_local_daily(
    time: NaiveTime,
    first_date: Option<NaiveDate>,
    advance_minutes: u32,
    after: f64,
) -> Option<f64> {
    next_daily(&Local, time, first_date, advance_minutes, after)
}

fn next_daily<T: TimeZone>(
    zone: &T,
    time: NaiveTime,
    first_date: Option<NaiveDate>,
    advance_minutes: u32,
    after: f64,
) -> Option<f64> {
    let advance = i64::from(advance_minutes) * 60;
    let cutoff = DateTime::<Utc>::from_timestamp((after.floor() as i64).checked_add(advance)?, 0)?;
    let today = cutoff.with_timezone(zone).date_naive();
    let mut date = first_date.map_or(today, |first| first.max(today));
    loop {
        let at = (resolve_local(zone, date.and_time(time))?.timestamp() - advance) as f64;
        if at > after {
            return Some(at);
        }
        date = date.succ_opt()?;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::{FixedOffset, MappedLocalTime};

    #[derive(Clone)]
    struct Eastern2026;

    impl TimeZone for Eastern2026 {
        type Offset = FixedOffset;

        fn from_offset(_: &Self::Offset) -> Self {
            Self
        }

        fn offset_from_local_date(&self, date: &NaiveDate) -> MappedLocalTime<Self::Offset> {
            self.offset_from_local_datetime(&date.and_time(NaiveTime::MIN))
        }

        fn offset_from_local_datetime(
            &self,
            local: &NaiveDateTime,
        ) -> MappedLocalTime<Self::Offset> {
            let summer = FixedOffset::west_opt(4 * 3600).unwrap();
            let winter = FixedOffset::west_opt(5 * 3600).unwrap();
            match [summer, winter].map(|offset| {
                self.offset_from_utc_datetime(&local.checked_sub_offset(offset).unwrap()) == offset
            }) {
                [true, true] => MappedLocalTime::Ambiguous(summer, winter),
                [true, false] => MappedLocalTime::Single(summer),
                [false, true] => MappedLocalTime::Single(winter),
                [false, false] => MappedLocalTime::None,
            }
        }

        fn offset_from_utc_date(&self, date: &NaiveDate) -> Self::Offset {
            self.offset_from_utc_datetime(&date.and_time(NaiveTime::MIN))
        }

        fn offset_from_utc_datetime(&self, utc: &NaiveDateTime) -> Self::Offset {
            let spring = parse_local_datetime("2026-03-08T07:00").unwrap();
            let fall = parse_local_datetime("2026-11-01T06:00").unwrap();
            let hours = if (spring..fall).contains(utc) { 4 } else { 5 };
            FixedOffset::west_opt(hours * 3600).unwrap()
        }
    }

    fn epoch(utc: &str) -> f64 {
        parse_local_datetime(utc).unwrap().and_utc().timestamp() as f64
    }

    #[test]
    fn daily_clock_survives_short_and_long_days() {
        let (_, time) = parse_daily_start("09:00").unwrap();
        for (after, next) in [
            ("2026-03-07T14:00", "2026-03-08T13:00"),
            ("2026-10-31T13:00", "2026-11-01T14:00"),
        ] {
            assert_eq!(
                next_daily(&Eastern2026, time, None, 0, epoch(after)),
                Some(epoch(next))
            );
        }
    }

    #[test]
    fn gap_shifts_one_occurrence_and_overlap_fires_once() {
        let (_, skipped) = parse_daily_start("02:30").unwrap();
        let gap_day = epoch("2026-03-08T07:30");
        assert_eq!(
            next_daily(&Eastern2026, skipped, None, 0, epoch("2026-03-07T08:00")),
            Some(gap_day)
        );
        assert_eq!(
            next_daily(&Eastern2026, skipped, None, 0, gap_day),
            Some(epoch("2026-03-09T06:30"))
        );

        let (_, repeated) = parse_daily_start("01:30").unwrap();
        let first = epoch("2026-11-01T05:30");
        assert_eq!(
            next_daily(&Eastern2026, repeated, None, 0, first - 1.0),
            Some(first)
        );
        assert_eq!(
            next_daily(&Eastern2026, repeated, None, 0, first),
            Some(epoch("2026-11-02T06:30"))
        );
    }

    #[test]
    fn first_date_and_advance_across_midnight() {
        let (date, time) = parse_daily_start("2026-04-10T00:10").unwrap();
        let first = epoch("2026-04-10T03:40");
        assert_eq!(
            next_daily(&Eastern2026, time, date, 30, epoch("2026-04-01T04:00")),
            Some(first)
        );
        assert_eq!(
            next_daily(&Eastern2026, time, date, 30, first - 0.5),
            Some(first)
        );
        assert_eq!(
            next_daily(&Eastern2026, time, date, 30, first),
            Some(first + 86400.0)
        );
        assert!(parse_daily_start("25:00").is_none());
    }
}
