//! The team's list and boxes on their own: claims, waits, assignments, and
//! a teammate's leaving.

use super::*;

fn team(names: &[&str]) -> Team {
    let mut team = Team::default();
    for name in names {
        team.join((*name).to_owned(), SessionId::generate());
    }
    team
}

#[test]
fn a_started_task_is_its_starters_and_a_second_claim_is_refused() {
    let mut team = team(&["api", "ui"]);
    team.add("define the trait".to_owned(), Vec::new()).unwrap();
    let started = team.update("api", 1, Some(TaskStatus::InProgress), None);
    assert_eq!(
        started.unwrap(),
        "Task 1 [in progress, api] define the trait"
    );
    let claimed = team.update("ui", 1, Some(TaskStatus::InProgress), None);
    assert_eq!(claimed.unwrap_err(), "Task 1 is api's.");
}

#[test]
fn a_waiting_task_cant_start_until_the_one_before_is_done() {
    let mut team = team(&["api"]);
    team.add("define the trait".to_owned(), Vec::new()).unwrap();
    team.add("snapshot tests".to_owned(), vec![1]).unwrap();
    let early = team.update("api", 2, Some(TaskStatus::InProgress), None);
    assert_eq!(
        early.unwrap_err(),
        "Task 2 waits for task 1, which isn't done."
    );
    team.update("api", 1, Some(TaskStatus::Done), None).unwrap();
    assert!(
        team.update("api", 2, Some(TaskStatus::InProgress), None)
            .is_ok()
    );
    assert_eq!(
        team.add("x".to_owned(), vec![9]).unwrap_err(),
        "No task has the id 9."
    );
}

#[test]
fn giving_a_task_to_a_teammate_tells_it_and_an_unknown_owner_is_refused() {
    let mut team = team(&["api", "ui"]);
    team.add("render the list".to_owned(), Vec::new()).unwrap();
    team.update(LEAD, 1, None, Some("ui".to_owned())).unwrap();
    let told = team.take("ui");
    assert_eq!(told.len(), 1);
    assert_eq!(told[0].from, LEAD);
    assert_eq!(
        told[0].text,
        "lead gave you task 1 [pending, ui] render the list"
    );
    assert_eq!(team.take("api"), []);
    let unknown = team.update(LEAD, 1, None, Some("db".to_owned()));
    assert_eq!(
        unknown.unwrap_err(),
        "No teammate is named db; the team is lead, api, ui."
    );
}

#[test]
fn a_teammate_that_leaves_returns_its_unfinished_tasks_and_takes_no_messages() {
    let mut team = team(&["api", "ui"]);
    team.add("one".to_owned(), Vec::new()).unwrap();
    team.add("two".to_owned(), Vec::new()).unwrap();
    team.update("api", 1, Some(TaskStatus::InProgress), None)
        .unwrap();
    team.update("api", 2, Some(TaskStatus::InProgress), None)
        .unwrap();
    team.update("api", 2, Some(TaskStatus::Done), None).unwrap();
    let message = TeamMessage {
        from: "ui".to_owned(),
        to: "api".to_owned(),
        idle: false,
        text: "left unread".to_owned(),
    };
    assert!(team.send("api", message));
    team.set_state("ui", MemberState::Idle);
    assert_eq!(team.leave("api"), [1]);
    // What it didn't take doesn't keep the team from falling quiet.
    assert!(team.quiet());
    assert_eq!(team.tasks[0].status, TaskStatus::Pending);
    assert_eq!(team.tasks[0].owner, None);
    assert_eq!(team.tasks[1].status, TaskStatus::Done);
    let message = TeamMessage {
        from: "ui".to_owned(),
        to: "api".to_owned(),
        idle: false,
        text: "hello".to_owned(),
    };
    assert!(!team.send("api", message));
    assert!(
        team.update("ui", 1, Some(TaskStatus::InProgress), None)
            .is_ok()
    );
}

#[test]
fn the_team_is_quiet_only_with_no_one_working_and_nothing_waiting() {
    let mut team = team(&["api"]);
    assert!(!team.quiet());
    team.set_state("api", MemberState::Idle);
    assert!(team.quiet());
    let message = TeamMessage {
        from: LEAD.to_owned(),
        to: "api".to_owned(),
        idle: false,
        text: "one more thing".to_owned(),
    };
    assert!(team.send("api", message.clone()));
    assert!(!team.quiet());
    team.take("api");
    assert!(team.send(LEAD, message));
    assert!(!team.quiet());
    assert!(team.news_for_lead());
}
