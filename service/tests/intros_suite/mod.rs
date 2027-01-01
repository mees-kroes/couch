//! Intros and credits come from a list that is fetched once a day, and AIOStreams is only asked for what it lacks.

use std::time::Duration;

use serde_json::{Value, json};

use crate::common::{Couch, Device};

const LIST: &str = "\
imdb_id,is_movie,season,episode,segment,start_ms,end_ms,confidence,submission_count,updated_at
tt1000,f,1,2,intro,4000,39000,1.000,1,2026-04-08T19:13:30Z
tt1000,f,1,2,outro,2589900,2619264,1.000,1,2026-07-22T14:37:22Z
tt1000,f,1,3,outro,2600000,2650000,1.000,1,2026-07-22T14:37:22Z
tt1000,f,1,4,intro,5000,40000,1.000,1,2026-07-22T14:37:22Z
tt1000,f,1,4,outro,2500000,2560000,1.000,1,2026-07-22T14:37:22Z
tt1000,f,1,4,post-credits,2560000,2600000,1.000,1,2026-07-22T14:37:22Z
tt31,t,0,0,outro,5787000,6050000,1.000,1,2026-07-22T14:37:22Z
";

/// Presses Play and gives the parts of the first answer that has something to play.
fn parts_of(device: &Device<'_>, title: &str, body: &str) -> Value {
    let mut answer = device
        .send(
            "POST",
            &format!("/api/play/{title}?profile=home"),
            Some(body),
        )
        .json();
    let play_id = answer["id"].as_str().unwrap().to_owned();
    for _ in 0..100 {
        if answer["status"] == "ready" {
            return answer["parts"].clone();
        }
        std::thread::sleep(Duration::from_millis(50));
        answer = device.page(&format!("/api/play/{play_id}?profile=home"));
    }
    panic!("{title} never got ready: {answer}");
}

fn part(kind: &str, start_ms: u64, end_ms: u64) -> Value {
    json!({ "kind": kind, "start_ms": start_ms, "end_ms": end_ms })
}

#[test]
fn intros_come_from_the_daily_list() {
    let couch = Couch::start_custom(|_, upstream, _| {
        LIST.clone_into(&mut upstream.intros.lock().unwrap());
    });
    let device = couch.connect("home");
    device.page("/api/home?profile=home");
    couch.wait_for_all_rows("home");
    let library = &couch.refresher.library;
    assert!(library.intros.refresh(&library.store).unwrap());
    assert!(
        !library.intros.refresh(&library.store).unwrap(),
        "nothing new within a day"
    );
    let asked = || {
        let all = couch.upstream.aio_asked();
        all.iter()
            .filter(|asked| asked.contains("/MediaSegments/"))
            .count()
    };
    let episode = |number: u32| {
        parts_of(
            &device,
            "series-1000",
            &json!({ "season": 1, "episode": number }).to_string(),
        )
    };

    // The list knows the intro: nobody else is asked.
    assert_eq!(
        episode(2),
        json!([
            part("intro", 4_000, 39_000),
            part("credits", 2_589_900, 2_619_264)
        ])
    );
    assert_eq!(asked(), 0);
    // It only knows the credits. The rest comes from AIOStreams, the credits do not.
    assert_eq!(
        episode(3),
        json!([
            part("recap", 0, 10_000),
            part("intro", 10_000, 95_000),
            part("ads", 1_200_000, 1_230_000),
            part("credits", 2_600_000, 2_650_000),
            part("preview", 2_880_000, 2_910_000),
        ])
    );
    assert_eq!(asked(), 1);
    // A scene after the credits: they are not the end of this episode.
    assert_eq!(episode(4), json!([part("intro", 5_000, 40_000)]));
    // It knows nothing of this one.
    assert_eq!(episode(5)[1], part("intro", 10_000, 95_000));
    assert_eq!(asked(), 2);
    let film = parts_of(&device, "movie-31", "{}");
    assert!(
        film.as_array()
            .unwrap()
            .contains(&part("credits", 5_787_000, 6_050_000)),
        "{film}"
    );
}
