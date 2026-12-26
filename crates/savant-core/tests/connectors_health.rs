#![allow(clippy::unwrap_used)]

//! Health and fitness exports end to end: made-up records in the real shapes, through
//! `connectors::import`, to daily totals and workouts that can be counted and added up.

mod common;

use common::{files_under, new_drive, read, zip};
use savant_core::connectors;

const APPLE_HEALTH: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE HealthData [
<!ELEMENT HealthData (ExportDate,Me,(Record|Workout|ActivitySummary)*)>
]>
<HealthData locale="en_US">
 <ExportDate value="2026-05-20 09:00:00 -0700"/>
 <Me HKCharacteristicTypeIdentifierDateOfBirth="1990-01-01"/>
 <Record type="HKQuantityTypeIdentifierStepCount" sourceName="Alex’s iPhone" unit="count" creationDate="2026-05-12 09:10:00 -0700" startDate="2026-05-12 09:00:00 -0700" endDate="2026-05-12 09:10:00 -0700" value="3000"/>
 <Record type="HKQuantityTypeIdentifierStepCount" sourceName="Alex’s iPhone" unit="count" creationDate="2026-05-12 18:10:00 -0700" startDate="2026-05-12 18:00:00 -0700" endDate="2026-05-12 18:10:00 -0700" value="2000"/>
 <Record type="HKQuantityTypeIdentifierStepCount" sourceName="Alex’s Apple Watch" unit="count" creationDate="2026-05-12 09:10:00 -0700" startDate="2026-05-12 09:00:00 -0700" endDate="2026-05-12 09:10:00 -0700" value="5400">
  <MetadataEntry key="HKMetadataKeySyncVersion" value="2"/>
 </Record>
 <Record type="HKQuantityTypeIdentifierDistanceWalkingRunning" sourceName="Alex’s Apple Watch" unit="mi" creationDate="2026-05-12 09:10:00 -0700" startDate="2026-05-12 09:00:00 -0700" endDate="2026-05-12 09:10:00 -0700" value="2.5"/>
 <Record type="HKQuantityTypeIdentifierActiveEnergyBurned" sourceName="Alex’s Apple Watch" unit="Cal" creationDate="2026-05-12 09:10:00 -0700" startDate="2026-05-12 09:00:00 -0700" endDate="2026-05-12 09:10:00 -0700" value="411.6"/>
 <Record type="HKQuantityTypeIdentifierRestingHeartRate" sourceName="Alex’s Apple Watch" unit="count/min" creationDate="2026-05-12 23:00:00 -0700" startDate="2026-05-12 00:00:00 -0700" endDate="2026-05-12 23:59:00 -0700" value="58"/>
 <Record type="HKCategoryTypeIdentifierSleepAnalysis" sourceName="Alex’s Apple Watch" creationDate="2026-05-13 07:00:00 -0700" startDate="2026-05-12 23:30:00 -0700" endDate="2026-05-13 03:30:00 -0700" value="HKCategoryValueSleepAnalysisAsleepCore"/>
 <Record type="HKCategoryTypeIdentifierSleepAnalysis" sourceName="Alex’s Apple Watch" creationDate="2026-05-13 07:00:00 -0700" startDate="2026-05-13 03:30:00 -0700" endDate="2026-05-13 06:42:00 -0700" value="HKCategoryValueSleepAnalysisAsleepDeep"/>
 <Record type="HKCategoryTypeIdentifierSleepAnalysis" sourceName="Alex’s Apple Watch" creationDate="2026-05-13 07:00:00 -0700" startDate="2026-05-12 23:00:00 -0700" endDate="2026-05-13 07:00:00 -0700" value="HKCategoryValueSleepAnalysisInBed"/>
 <Workout workoutActivityType="HKWorkoutActivityTypeRunning" duration="28" durationUnit="min" totalDistance="5.21" totalDistanceUnit="km" totalEnergyBurned="312" totalEnergyBurnedUnit="kcal" sourceName="Alex’s Apple Watch" creationDate="2026-05-12 07:30:00 -0700" startDate="2026-05-12 07:01:00 -0700" endDate="2026-05-12 07:29:00 -0700"/>
 <Workout workoutActivityType="HKWorkoutActivityTypeTraditionalStrengthTraining" duration="45.5" durationUnit="min" sourceName="Alex’s Apple Watch" creationDate="2026-05-14 19:00:00 -0700" startDate="2026-05-14 18:10:00 -0700" endDate="2026-05-14 18:55:30 -0700">
  <WorkoutEvent type="HKWorkoutEventTypePause" date="2026-05-14 18:20:00 -0700"/>
  <WorkoutStatistics type="HKQuantityTypeIdentifierActiveEnergyBurned" startDate="2026-05-14 18:10:00 -0700" endDate="2026-05-14 18:55:30 -0700" sum="220" unit="Cal"/>
  <WorkoutStatistics type="HKQuantityTypeIdentifierHeartRate" startDate="2026-05-14 18:10:00 -0700" endDate="2026-05-14 18:55:30 -0700" average="128" minimum="90" maximum="160" unit="count/min"/>
 </Workout>
 <ActivitySummary dateComponents="2026-05-12" activeEnergyBurned="411.6" activeEnergyBurnedGoal="500" activeEnergyBurnedUnit="Cal" appleExerciseTime="31" appleExerciseTimeGoal="30" appleStandHours="10" appleStandHoursGoal="12"/>
</HealthData>
"#;

#[test]
fn an_apple_health_export_becomes_days_and_workouts() {
    let (dir, drive) = new_drive();
    let export = zip(dir.path(), "export.zip", &[("apple_health_export/export.xml", APPLE_HEALTH.as_bytes())]);
    let report = connectors::import(&drive, "apple-health", &export, "personal", None).unwrap();
    assert!(report.warnings.is_empty(), "{:?}", report.warnings);
    assert_eq!(
        files_under(&drive, "/personal/apple-health"),
        ["/personal/apple-health/me/days/2026-05.md", "/personal/apple-health/me/workouts/2026-05.md"]
    );
    let days = read(&drive, "/personal/apple-health/me/days/2026-05.md");
    // The Watch counted more than the iPhone that day (5,400 against 5,000): its count, not both.
    assert!(
        days.contains("**5,400 steps** · 4.0 km · 412 kcal active · 31 min exercise · resting heart rate 58"),
        "{days}"
    );
    // Asleep from 23:30 to 06:42 (in bed doesn't count), on the morning you woke up.
    assert!(days.contains("## Wednesday 13 May") && days.contains("slept 7 h 12 min"), "{days}");
    let workouts = read(&drive, "/personal/apple-health/me/workouts/2026-05.md");
    assert!(workouts.contains("**Running** · 5.21 km · 28 min · 312 kcal"), "{workouts}");
    assert!(
        workouts.contains("**Traditional Strength Training** · 46 min · 220 kcal · average heart rate 128"),
        "{workouts}"
    );
    // Again: nothing new.
    connectors::import(&drive, "apple-health", &export, "personal", None).unwrap();
    assert_eq!(read(&drive, "/personal/apple-health/me/days/2026-05.md"), days);
}

/// A German phone's export: `Export.xml`, a workout whose records are also at the top level,
/// a placeholder from 1970, and iOS 16.0's doubled attribute.
const APPLE_HEALTH_DE: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE HealthData [
<!-- HealthKit Export Version: 17 -->
]>
<HealthData locale="de_DE">
 <Record type="HKQuantityTypeIdentifierStepCount" sourceName="iPhone" unit="count" startDate="2026-06-02 10:00:00 +0200" endDate="2026-06-02 10:10:00 +0200" value="1200"/>
 <Record type="HKQuantityTypeIdentifierStepCount" sourceName="iPhone" unit="count" startDate="1970-01-01 01:00:00 +0100" endDate="1970-01-01 01:00:00 +0100" value="999999"/>
 <Workout workoutActivityType="HKWorkoutActivityTypeWalking" duration="20" durationUnit="min" sourceName="iPhone" startDate="2026-06-02 10:00:00 +0200" endDate="2026-06-02 10:20:00 +0200">
  <Record type="HKQuantityTypeIdentifierStepCount" sourceName="iPhone" unit="count" startDate="2026-06-02 10:00:00 +0200" endDate="2026-06-02 10:10:00 +0200" value="1200"/>
  <WorkoutActivity uuid="A" startDate="2026-06-02 10:00:00 +0200" endDate="2026-06-02 10:20:00 +0200" duration="20" durationUnit="min">
   <WorkoutStatistics type="HKQuantityTypeIdentifierHeartRate" startDate="2026-06-02 10:00:00 +0200" startDate="2026-06-02 10:00:00 +0200" endDate="2026-06-02 10:20:00 +0200" average="101" unit="count/min"/>
  </WorkoutActivity>
  <WorkoutStatistics type="HKQuantityTypeIdentifierDistanceWalkingRunning" startDate="2026-06-02 10:00:00 +0200" endDate="2026-06-02 10:20:00 +0200" sum="1.6" unit="km"/>
 </Workout>
</HealthData>
"#;

#[test]
fn an_export_from_a_phone_in_another_language_reads_the_same() {
    let (dir, drive) = new_drive();
    let export = zip(dir.path(), "Export.zip", &[("apple_health_export/Export.xml", APPLE_HEALTH_DE.as_bytes())]);
    connectors::import(&drive, "apple-health", &export, "personal", None).unwrap();
    let days = read(&drive, "/personal/apple-health/me/days/2026-06.md");
    assert!(days.contains("**1,200 steps**"), "a workout's records are counted once: {days}");
    assert!(!files_under(&drive, "/personal/apple-health").iter().any(|f| f.contains("1970")), "no placeholder days");
    let workouts = read(&drive, "/personal/apple-health/me/workouts/2026-06.md");
    assert!(workouts.contains("**Walking** · 1.60 km · 20 min · average heart rate 101"), "{workouts}");
}

#[test]
fn something_else_is_not_taken_for_an_apple_health_export() {
    let (dir, drive) = new_drive();
    let export = zip(dir.path(), "export.zip", &[("notes.txt", b"hello")]);
    let err = connectors::import(&drive, "apple-health", &export, "personal", None).unwrap_err();
    assert!(err.to_string().contains("Export All Health Data"), "{err}");
}

const STRAVA: &str = "Activity ID,Activity Date,Activity Name,Activity Type,Activity Description,Elapsed Time,Distance,Max Heart Rate,Relative Effort,Commute,Activity Private Note,Activity Gear,Filename,Athlete Weight,Bike Weight,Elapsed Time,Moving Time,Distance,Max Speed,Average Speed,Elevation Gain,Elevation Loss,Elevation Low,Elevation High,Max Grade,Average Grade,Average Positive Grade,Average Negative Grade,Max Cadence,Average Cadence,Max Heart Rate,Average Heart Rate,Max Watts,Average Watts,Calories,Media
21410014532,\"May 20, 2026, 2:12:12 PM\",Lunch run,Run,\"Easy with [strava://athletes/9/1]Sam\",4286,13.43,,,false,,,activities/21410014532.fit.gz,,,4286.0,4200.0,13435.1,,,120.0,,,,,,,,,,,148.0,,,700.0,\"\"
18550859253,\"May 21, 2026, 5:35:05 AM\",Pool,Swim,,1800,\"2,050\",,,false,,,,,,1800.0,1700.0,,,,,,,,,,,,,,,,,,,\"\"
";

#[test]
fn strava_activities_become_workouts() {
    let (dir, drive) = new_drive();
    let export = zip(
        dir.path(),
        "export_123.zip",
        &[
            ("activities.csv", STRAVA.as_bytes()),
            ("profile.csv", b"Athlete ID,Email Address,First Name\n123,alex@example.com,Alex\n"),
        ],
    );
    let report = connectors::import(&drive, "strava", &export, "personal", None).unwrap();
    assert!(report.warnings.is_empty(), "{:?}", report.warnings);
    let month = read(&drive, "/personal/strava/alex@example.com/workouts/2026-05.md");
    // The exact metres and moving time, not the rounded kilometres shown first.
    assert!(month.contains("**Run** · 13.44 km · 1 h 10 min · 700 kcal · 120 m climbed · average heart rate 148 · Lunch run · Easy with Sam"), "{month}");
    // A swim's shown distance is metres, with a thousands comma.
    assert!(month.contains("**Swim** · 2.05 km · 28 min · Pool"), "{month}");
}

#[test]
fn samsung_health_folders_become_days_and_workouts() {
    let (dir, drive) = new_drive();
    let folder = "samsunghealth_alex.m_20260516123456";
    let day_summary = "\u{feff}com.samsung.shealth.tracker.pedometer_day_summary,6313013,21\ncreate_sh_ver,step_count,distance,calorie,deviceuuid,day_time\n1,8000,6000.5,300.2,PhoneAAA,1778457600000,\n1,9500,7100,350,VfS0qUERdZ,1778457600000,\n1,9000,6900,340,WatchBBB,1778457600000,\n";
    let sleep = "com.samsung.shealth.sleep,6313013,62\nsleep_duration,com.samsung.health.sleep.start_time,com.samsung.health.sleep.end_time,com.samsung.health.sleep.time_offset,com.samsung.health.sleep.datauuid\n420,2026-05-11 19:30:00.000,2026-05-12 02:30:00.000,UTC+0330,s1,\n";
    let exercise = "com.samsung.shealth.exercise,6313013,73\ncom.samsung.health.exercise.start_time,com.samsung.health.exercise.time_offset,com.samsung.health.exercise.exercise_type,com.samsung.health.exercise.duration,com.samsung.health.exercise.distance,com.samsung.health.exercise.calorie,com.samsung.health.exercise.mean_heart_rate,com.samsung.health.exercise.datauuid,title\n2026-05-12 03:00:00.000,UTC+0330,1002,1800000,5000,320,150,e1,,\n";
    let export = zip(
        dir.path(),
        "samsung.zip",
        &[
            (
                &format!("{folder}/com.samsung.shealth.tracker.pedometer_day_summary.20260516123456.csv"),
                day_summary.as_bytes(),
            ),
            (&format!("{folder}/com.samsung.shealth.sleep.20260516123456.csv"), sleep.as_bytes()),
            (&format!("{folder}/com.samsung.shealth.sleep_combined.20260516123456.csv"), b"x,1,1\na,b\n"),
            (&format!("{folder}/com.samsung.shealth.exercise.20260516123456.csv"), exercise.as_bytes()),
        ],
    );
    connectors::import(&drive, "samsung-health", &export, "personal", None).unwrap();
    let days = read(&drive, "/personal/samsung-health/alex.m/days/2026-05.md");
    // All devices together (9,500), not the phone's or the watch's count, and never their sum.
    assert!(days.contains("**9,500 steps** · 7.1 km · 350 kcal active"), "{days}");
    assert!(days.contains("slept 7 h"), "{days}");
    let workouts = read(&drive, "/personal/samsung-health/alex.m/workouts/2026-05.md");
    assert!(workouts.contains("**Running** · 5.00 km · 30 min · 320 kcal · average heart rate 150"), "{workouts}");
}

#[test]
fn google_health_comes_in_with_a_takeout() {
    let (dir, drive) = new_drive();
    let export = zip(
        dir.path(),
        "takeout-20260601T000000Z-1-001.zip",
        &[
            (
                "Takeout/Google Health/Physical Activity_GoogleData/steps_2026-05-12.csv",
                b"timestamp,steps,data source\n2026-05-12T15:00:00Z,4000,Charge 6\n2026-05-12T16:00:00Z,3000,Charge 6\n2026-05-12T15:00:00Z,5000,Google Health App\n",
            ),
            (
                "Takeout/Google Health/Physical Activity_GoogleData/heart_rate_variability_2026-05-12.csv",
                b"timestamp,root mean square of successive differences milliseconds,standard deviation milliseconds,data source\n2026-05-12T15:00:00Z,40,30,Charge 6\n",
            ),
            (
                "Takeout/Google Health/Physical Activity_GoogleData/daily_resting_heart_rate.csv",
                b"timestamp,beats per minute,data source\n2026-05-12T00:00:00Z,57,Charge 6\n",
            ),
            (
                "Takeout/Google Health/Health Fitness Data_GoogleData/UserExercises_2026-05-12.csv",
                b"exercise_id,exercise_start,exercise_end,utc_offset,activity_name,tracker_total_calories,tracker_total_distance_mm,tracker_avg_heart_rate\n1009668478204974000,2026-05-12 14:54:00+0000,2026-05-12 15:33:00+0000,-04:00,Run,410,6200000,151\n",
            ),
            (
                "Takeout/Google Health/Global Export Data/steps-2026-05-12.json",
                br#"[{"dateTime":"05/12/26 15:00:00","value":"99999"}]"#,
            ),
            ("Takeout/Profile/Profile.json", br#"{ "emails": [{ "value": "alex@gmail.com", "primary": true }] }"#),
        ],
    );
    let report = connectors::import(&drive, "takeout", &export, "personal", None).unwrap();
    assert!(report.info.iter().any(|i| i.contains("Google Health")), "{:?}", report.info);
    let days = read(&drive, "/personal/fitbit/alex@gmail.com/days/2026-05.md");
    // The tracker's 7,000 beats the phone's 5,000; the older files' copy isn't added.
    assert!(days.contains("**7,000 steps**") && days.contains("resting heart rate 57"), "{days}");
    let workouts = read(&drive, "/personal/fitbit/alex@gmail.com/workouts/2026-05.md");
    assert!(workouts.contains("**Run** · 6.20 km · 39 min · 410 kcal · average heart rate 151"), "{workouts}");
}
