//! Workflows: which tabs to open, with which roles, and the tasks to give them.
//! Some are built in; `[[workflow]]` in config.toml adds to them or replaces them.

use serde::{Deserialize, Serialize};

/// Stand-ins for the agents chosen when the workflow starts.
pub const AUTHOR: &str = "author";
pub const REVIEWER: &str = "reviewer";

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Workflow {
    pub name: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub description: String,
    /// Profiles to preselect for the two kinds of agents.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub author: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub reviewer: String,
    /// A shell command that must succeed before reviewers are asked.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub checks: String,
    /// Stop and ask the user after so many failed rounds (0 = the default).
    #[serde(skip_serializing_if = "is_zero")]
    pub rounds: u32,
    #[serde(rename = "step")]
    pub steps: Vec<Step>,
}

fn is_zero(n: &u32) -> bool {
    *n == 0
}

/// A task, started once the step before it is done.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Step {
    pub role: String,
    /// "author" (the default), "reviewer" or a profile. Several do the step
    /// at the same time, each in its own worktree.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub agents: Vec<String>,
    /// The task's title; `{task}` is what the user asked for. Empty = just that.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub title: String,
    /// More about it; `{tabs}` names the tabs of the step before.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub details: String,
    /// The roles that review it.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub reviews: Vec<String>,
    /// This step writes the code, even if nothing else about it says so.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub writes: bool,
}

/// What a role does in a workflow.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Part {
    Off,
    /// A step before the code is written.
    Before,
    Writes,
    Reviews,
    /// A step before, and a review.
    Both,
    /// A step once the code is done.
    After,
}

impl Part {
    pub fn label(self) -> &'static str {
        match self {
            Part::Off => "",
            Part::Before => "goes first",
            Part::Writes => "writes the code",
            Part::Reviews => "reviews",
            Part::Both => "goes first + reviews",
            Part::After => "goes last",
        }
    }

    /// What a role does when it is switched on.
    pub fn usual(role: &str) -> Part {
        match role {
            "planner" => Part::Before,
            "tester" => Part::Both,
            "judge" => Part::After,
            _ => Part::Reviews,
        }
    }

    /// The next choice; who writes is chosen separately.
    pub fn next(self, back: bool) -> Part {
        const ALL: [Part; 5] = [Part::Off, Part::Before, Part::Reviews, Part::Both, Part::After];
        let i = ALL.iter().position(|p| *p == self).unwrap_or(0);
        ALL[(i + if back { ALL.len() - 1 } else { 1 }) % ALL.len()]
    }
}

impl Step {
    pub fn agents(&self) -> Vec<&str> {
        if self.agents.is_empty() {
            vec![AUTHOR]
        } else {
            self.agents.iter().map(String::as_str).collect()
        }
    }
}

impl Workflow {
    /// The step that writes the code, whose tabs get worktrees of their own.
    pub fn writer(&self) -> Result<usize, String> {
        let marked = self.steps.iter().any(|s| s.writes);
        let writes =
            |s: &Step| s.writes || !marked && (!s.reviews.is_empty() || s.agents.len() > 1 || s.role == "implementer");
        let mut found = self.steps.iter().enumerate().filter(|(_, s)| writes(s)).map(|(i, _)| i);
        match (found.next(), found.next()) {
            (Some(i), None) => Ok(i),
            (None, _) => Err("no step writes code (one needs reviews, or the role implementer)".into()),
            _ => Err("only one step can write code (have reviews, several agents, or the role implementer)".into()),
        }
    }

    pub fn check(&self) -> Result<(), String> {
        let writer = &self.steps[self.writer()?];
        if writer.agents.len() > 1 && !writer.reviews.is_empty() {
            return Err("a step done by several agents can't have reviews; compare them in the next step".into());
        }
        for role in self.steps.iter().flat_map(|s| s.reviews.iter().chain([&s.role])) {
            if crate::roles::name(role).as_deref() != Some(role) {
                return Err(format!("'{role}' is not a role name"));
            }
        }
        Ok(())
    }

    /// Several agents write at the same time.
    pub fn is_contest(&self) -> bool {
        self.writer().is_ok_and(|w| self.steps[w].agents.len() > 1)
    }

    /// What each role does: those in `names`, and any others it uses.
    pub fn parts(&self, names: &[String]) -> Vec<(String, Part)> {
        let writer = self.writer().unwrap_or(0);
        let reviews = self.steps.get(writer).map(|s| s.reviews.clone()).unwrap_or_default();
        let mut all: Vec<String> = names.to_vec();
        for r in self.steps.iter().map(|s| &s.role).chain(&reviews) {
            if !all.contains(r) {
                all.push(r.clone());
            }
        }
        let part = |role: &String| match self.steps.iter().position(|s| s.role == *role) {
            Some(i) if i == writer => Part::Writes,
            Some(i) if i < writer && reviews.contains(role) => Part::Both,
            Some(i) if i < writer => Part::Before,
            Some(_) => Part::After,
            None if reviews.contains(role) => Part::Reviews,
            None => Part::Off,
        };
        all.into_iter().map(|r| (r.clone(), part(&r))).collect()
    }

    /// The step of a role that goes before (or after) the code, and what this
    /// workflow then tells whoever writes the code.
    fn step_of(&self, role: &str, before: bool) -> Option<(Step, &str)> {
        let w = self.writer().ok()?;
        let steps = if before { &self.steps[..w] } else { &self.steps[w + 1..] };
        let step = steps.iter().find(|s| s.role == role)?;
        Some((step.clone(), &self.steps[w].details))
    }

    /// This workflow with other roles. What a role that goes first or last is
    /// told comes from here, or else from one of the `known` workflows.
    pub fn with_parts(&self, parts: &[(String, Part)], known: &[Workflow]) -> Result<Workflow, String> {
        let (writer, _) = parts
            .iter()
            .find(|(_, p)| *p == Part::Writes)
            .ok_or("one role has to write the code")?;
        let base = &self.steps[self.writer()?];
        let find = |role: &str, before: bool| {
            let others = known.iter().filter(|w| !w.is_contest());
            [self].into_iter().chain(others).find_map(|w| w.step_of(role, before))
        };
        let mut steps = vec![];
        let mut told: Vec<&str> = vec![];
        for (role, _) in parts.iter().filter(|(_, p)| matches!(p, Part::Before | Part::Both)) {
            match find(role, true) {
                Some((step, details)) => {
                    steps.push(step);
                    if !details.is_empty() && !told.contains(&details) {
                        told.push(details);
                    }
                }
                None => steps.push(Step {
                    role: role.clone(),
                    title: format!("{role}: {{task}}"),
                    details: "Do your part before the code is written. What you finish this task with is passed on."
                        .into(),
                    ..Default::default()
                }),
            }
        }
        // Its own words, unless they are about steps that aren't there any more.
        if steps.is_empty() && self.writer()? == 0 {
            told.push(&base.details);
        }
        let reviews = parts.iter().filter(|(_, p)| matches!(p, Part::Reviews | Part::Both));
        steps.push(Step {
            role: writer.clone(),
            details: told.join(" "),
            reviews: reviews.map(|(r, _)| r.clone()).collect(),
            writes: true,
            ..base.clone()
        });
        for (role, _) in parts.iter().filter(|(_, p)| *p == Part::After) {
            steps.push(find(role, false).map(|(s, _)| s).unwrap_or_else(|| Step {
                role: role.clone(),
                agents: vec![REVIEWER.into()],
                title: format!("{role}: {{task}}"),
                details: "The code is done. Look at it with: aiparty diff {tabs}".into(),
                ..Default::default()
            }));
        }
        let w = Workflow { steps, ..self.clone() };
        w.check()?;
        Ok(w)
    }

    /// "implementer → quality + security"
    pub fn outline(&self) -> String {
        let steps = self.steps.iter().map(|s| match s.agents().len() {
            1 => s.role.clone(),
            n => format!("{n} × {}", s.role),
        });
        let reviews = self
            .steps
            .iter()
            .filter(|s| !s.reviews.is_empty())
            .map(|s| format!("review by {}", s.reviews.join(" + ")));
        steps.chain(reviews).collect::<Vec<_>>().join(" → ")
    }
}

/// The built-in workflows and the user's own; one with the same name replaces
/// a built-in one.
pub fn all(own: &[Workflow]) -> Vec<Workflow> {
    let mut v = built_in();
    for w in own.iter().filter(|w| !w.name.trim().is_empty()) {
        match v.iter_mut().find(|b| b.name.eq_ignore_ascii_case(&w.name)) {
            Some(b) => *b = w.clone(),
            None => v.push(w.clone()),
        }
    }
    v
}

fn built_in() -> Vec<Workflow> {
    let step = |role: &str, reviews: &[&str]| Step {
        role: role.into(),
        reviews: reviews.iter().map(|r| r.to_string()).collect(),
        ..Default::default()
    };
    let flow = |name: &str, description: &str, steps: Vec<Step>| Workflow {
        name: name.into(),
        description: description.into(),
        steps,
        ..Default::default()
    };
    vec![
        flow(
            "Build and review",
            "One agent writes, two review: quality and security",
            vec![step("implementer", &["quality", "security"])],
        ),
        flow(
            "Quick review",
            "One agent writes, one reviews. For small changes",
            vec![step("implementer", &["quality"])],
        ),
        flow(
            "Plan first",
            "You approve a plan first. For large changes",
            vec![
                Step {
                    title: "Plan: {task}".into(),
                    details: "Write the plan and show it to the user. Once they approve it, finish this task with the \
                              whole plan as its result: that starts the implementer. Don't add tasks to the board."
                        .into(),
                    ..step("planner", &[])
                },
                Step {
                    details: "Follow the plan the user approved.".into(),
                    ..step("implementer", &["quality", "security"])
                },
            ],
        ),
        flow(
            "Test first",
            "One writes failing tests, another makes them pass",
            vec![
                Step {
                    agents: vec![REVIEWER.into()],
                    title: "Write failing tests: {task}".into(),
                    details: "Commit the tests in this folder. The implementer continues on the same branch.".into(),
                    ..step("tester", &[])
                },
                Step {
                    details: "Make the tests that were committed on this branch pass, without changing them.".into(),
                    ..step("implementer", &["tester", "quality"])
                },
            ],
        ),
        flow(
            "Bake-off",
            "Two solve the same task, a third compares them",
            vec![
                Step {
                    agents: vec![AUTHOR.into(), REVIEWER.into()],
                    details: "Another agent does the same task separately. Don't look at its work.".into(),
                    ..step("implementer", &[])
                },
                Step {
                    agents: vec![REVIEWER.into()],
                    title: "Compare the solutions: {task}".into(),
                    details: "The solutions are in the tabs {tabs}.".into(),
                    ..step("judge", &[])
                },
            ],
        ),
    ]
}

/// A branch name for a task: "Fix the parser's URLs" → "fix-the-parser-s-urls".
pub fn branch_name(task: &str) -> String {
    let words = task.lines().next().unwrap_or("").to_lowercase();
    let mut out = String::new();
    for w in words.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()) {
        if !out.is_empty() && out.chars().count() + w.chars().count() >= 40 {
            break;
        }
        if !out.is_empty() {
            out.push('-');
        }
        out.extend(w.chars().take(40));
    }
    if out.is_empty() { "work".into() } else { out }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn built_in_workflows_are_valid() {
        for w in built_in() {
            w.check().unwrap_or_else(|e| panic!("{}: {e}", w.name));
            for role in w.steps.iter().flat_map(|s| s.reviews.iter().chain([&s.role])) {
                assert!(crate::roles::brief(role).is_some(), "{role}");
            }
        }
        assert_eq!(
            built_in()[2].outline(),
            "planner → implementer → review by quality + security"
        );
        assert!(built_in()[4].is_contest());
    }

    #[test]
    fn roles_can_be_chosen() {
        let all = built_in();
        let names: Vec<String> = ["planner", "tester", "implementer", "quality", "security", "docs"]
            .map(String::from)
            .to_vec();
        // Taking a workflow apart and putting it together changes nothing.
        for w in all.iter().filter(|w| !w.is_contest()) {
            let again = w.with_parts(&w.parts(&names), &all).unwrap();
            assert_eq!(again.outline(), w.outline());
            let words = |w: &Workflow| {
                w.steps
                    .iter()
                    .map(|s| (s.title.clone(), s.details.clone()))
                    .collect::<Vec<_>>()
            };
            assert_eq!(words(&again), words(w));
        }
        let mut parts = all[0].parts(&names);
        assert_eq!(parts.last().unwrap(), &("docs".to_string(), Part::Off));
        let mut set = |role: &str, p: Part| parts.iter_mut().find(|(r, _)| r == role).unwrap().1 = p;
        set("planner", Part::Before);
        set("tester", Part::Both);
        set("security", Part::Off);
        set("docs", Part::After);
        let w = all[0].with_parts(&parts, &all).unwrap();
        assert_eq!(
            w.outline(),
            "planner → tester → implementer → docs → review by tester + quality"
        );
        assert!(w.steps[0].details.contains("approve") && w.steps[2].details.contains("tests"));
        assert_eq!(w.parts(&names), parts);

        // Another role can write, also without any review; somebody has to.
        for (r, p) in &mut parts {
            *p = if r == "docs" { Part::Writes } else { Part::Off };
        }
        let w = all[2].with_parts(&parts, &all).unwrap();
        assert!(w.outline() == "docs" && w.steps[0].details.is_empty());
        parts.iter_mut().for_each(|(_, p)| *p = Part::Off);
        assert!(all[0].with_parts(&parts, &all).is_err());
    }

    #[test]
    fn own_workflows_add_or_replace() {
        let text = "[[workflow]]\nname = \"quick review\"\nchecks = \"make test\"\n[[workflow.step]]\nrole = \"implementer\"\n\
                    [[workflow]]\nname = \"docs\"\n[[workflow.step]]\nrole = \"writer\"\n";
        let cfg: crate::config::Config = toml::from_str(text).unwrap();
        let v = all(&cfg.workflows);
        assert_eq!(v.len(), built_in().len() + 1);
        assert!(v[1].checks == "make test" && v[1].check().is_ok());
        assert!(v.last().unwrap().check().unwrap_err().contains("writes code"));
        // Saving the settings keeps them.
        let back: crate::config::Config = toml::from_str(&toml::to_string_pretty(&cfg).unwrap()).unwrap();
        assert_eq!(back.workflows, cfg.workflows);
    }

    #[test]
    fn branches_are_named_after_the_task() {
        assert_eq!(branch_name("Fix the parser's URLs!"), "fix-the-parser-s-urls");
        assert_eq!(branch_name("Izlabot kļūdu\nmore"), "izlabot-kļūdu");
        assert_eq!(branch_name("--- ../"), "work");
        assert!(branch_name(&"word ".repeat(30)).chars().count() <= 40);
    }
}
