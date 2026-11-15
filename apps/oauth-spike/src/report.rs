use std::fmt::Write as _;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Status {
    Pass,
    Blocked,
    Fail,
}

impl Status {
    pub fn label(self) -> &'static str {
        match self {
            Self::Pass => "PASS",
            Self::Blocked => "BLOCKED",
            Self::Fail => "FAIL",
        }
    }

    pub fn exit_code(self) -> u8 {
        match self {
            Self::Pass => 0,
            Self::Fail => 1,
            Self::Blocked => 2,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StepReport {
    pub name: &'static str,
    pub status: Status,
    pub detail: String,
}

impl StepReport {
    pub fn pass(name: &'static str, detail: impl Into<String>) -> Self {
        Self {
            name,
            status: Status::Pass,
            detail: detail.into(),
        }
    }

    pub fn blocked(name: &'static str, detail: impl Into<String>) -> Self {
        Self {
            name,
            status: Status::Blocked,
            detail: detail.into(),
        }
    }

    pub fn fail(name: &'static str, detail: impl Into<String>) -> Self {
        Self {
            name,
            status: Status::Fail,
            detail: detail.into(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Report {
    pub steps: Vec<StepReport>,
}

impl Report {
    pub fn new() -> Self {
        Self { steps: Vec::new() }
    }

    pub fn from_step(step: StepReport) -> Self {
        Self { steps: vec![step] }
    }

    pub fn push(&mut self, step: StepReport) {
        self.steps.push(step);
    }

    pub fn overall(&self) -> Status {
        if self.steps.iter().any(|step| step.status == Status::Fail) {
            Status::Fail
        } else if self.steps.iter().any(|step| step.status == Status::Blocked) {
            Status::Blocked
        } else {
            Status::Pass
        }
    }

    pub fn exit_code(&self) -> u8 {
        self.overall().exit_code()
    }

    /// Renders the summary. Step details are constructed without secrets.
    pub fn render(&self) -> String {
        let mut output = String::from("olyvo-oauth-spike\n");
        for step in &self.steps {
            let _ = writeln!(
                output,
                "{:<9} {:<11} {}",
                step.name,
                step.status.label(),
                step.detail
            );
        }
        let _ = writeln!(output, "overall: {}", self.overall().label());
        output
    }
}

impl Default for Report {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn overall_status_prefers_fail_then_blocked() {
        let mut report = Report::new();
        report.push(StepReport::pass("signing", "ok"));
        assert_eq!(report.overall(), Status::Pass);
        report.push(StepReport::blocked("keychain", "blocked"));
        assert_eq!(report.overall(), Status::Blocked);
        report.push(StepReport::fail("rclone", "failed"));
        assert_eq!(report.overall(), Status::Fail);
        assert_eq!(report.exit_code(), 1);
    }

    #[test]
    fn render_has_one_line_per_step_and_an_overall_line() {
        let report = Report::from_step(StepReport::blocked(
            "keychain",
            "signed app lacks the data-protection entitlement",
        ));
        let rendered = report.render();
        assert!(rendered.contains("keychain  BLOCKED"));
        assert!(rendered.contains("overall: BLOCKED"));
        assert!(!rendered.contains("sentinel-token"));
    }
}
