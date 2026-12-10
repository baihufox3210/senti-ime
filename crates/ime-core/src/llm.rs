use ime_protocol::CtxId;

#[derive(Debug, Clone, PartialEq)]
pub struct CompletionHint {
    pub rest: String,
    pub conf: f32,
}

#[derive(Debug, Clone, PartialEq)]
pub struct LlmJob {
    pub ctx: CtxId,
    pub generation: u64,
    pub context: String,
    pub candidates: Vec<String>,
    pub costs: Vec<Option<f32>>,
    pub want_prediction: bool,
    pub completion: Option<CompletionHint>,
}

impl LlmJob {
    pub fn priming(ctx: CtxId, generation: u64, context: String) -> Self {
        LlmJob {
            ctx,
            generation,
            context,
            candidates: vec![String::new()],
            costs: vec![None],
            want_prediction: false,
            completion: None,
        }
    }

    pub fn is_priming(&self) -> bool {
        !self.want_prediction
            && self.completion.is_none()
            && !self.candidates.is_empty()
            && self.candidates.iter().all(String::is_empty)
    }

    pub fn cost(&self, i: usize) -> Option<f32> {
        self.costs.get(i).copied().flatten()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LlmResult {
    pub ctx: CtxId,
    pub generation: u64,
    pub best: Option<usize>,
    pub ghost: Option<String>,
    pub ghost_breaks: Vec<usize>,
}

impl LlmResult {
    pub fn empty(job: &LlmJob) -> Self {
        LlmResult {
            ctx: job.ctx,
            generation: job.generation,
            best: None,
            ghost: None,
            ghost_breaks: Vec::new(),
        }
    }

    pub fn is_for(&self, job: &LlmJob) -> bool {
        self.ctx == job.ctx && self.generation == job.generation
    }

    pub fn best_in<'a>(&self, job: &'a LlmJob) -> Option<&'a str> {
        if !self.is_for(job) {
            return None;
        }
        job.candidates.get(self.best?).map(String::as_str)
    }

    pub fn ghost_for(&self, job: &LlmJob) -> Option<&str> {
        if !self.is_for(job) || !job.want_prediction {
            return None;
        }
        self.ghost.as_deref().filter(|g| !g.is_empty())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn job() -> LlmJob {
        LlmJob {
            ctx: 7,
            generation: 3,
            context: "今天天氣".into(),
            candidates: vec!["很好".into(), "很糟".into()],
            costs: vec![],
            want_prediction: true,
            completion: None,
        }
    }

    fn result(best: Option<usize>, ghost: Option<&str>) -> LlmResult {
        LlmResult {
            best,
            ghost: ghost.map(str::to_owned),
            ..LlmResult::empty(&job())
        }
    }

    #[test]
    fn empty_matches_job_and_changes_nothing() {
        let j = job();
        let r = LlmResult::empty(&j);
        assert!(r.is_for(&j));
        assert_eq!(r.best_in(&j), None);
        assert_eq!(r.ghost_for(&j), None);
    }

    #[test]
    fn is_for_requires_same_ctx_and_generation() {
        let j = job();
        let r = LlmResult::empty(&j);
        assert!(!r.is_for(&LlmJob { ctx: 8, ..job() }));
        assert!(!r.is_for(&LlmJob {
            generation: 4,
            ..job()
        }));
    }

    #[test]
    fn best_in_returns_selected_candidate() {
        let j = job();
        assert_eq!(result(Some(1), None).best_in(&j), Some("很糟"));
    }

    #[test]
    fn best_in_rejects_out_of_range_index() {
        assert_eq!(result(Some(2), None).best_in(&job()), None);
    }

    #[test]
    fn stale_result_is_ignored() {
        let newer = LlmJob {
            generation: 4,
            ..job()
        };
        let r = result(Some(0), Some("，適合出門"));
        assert_eq!(r.best_in(&newer), None);
        assert_eq!(r.ghost_for(&newer), None);
    }

    #[test]
    fn ghost_requires_prediction_request_and_non_empty_text() {
        let j = job();
        assert_eq!(
            result(None, Some("，適合出門")).ghost_for(&j),
            Some("，適合出門")
        );
        assert_eq!(result(None, Some("")).ghost_for(&j), None);

        let no_prediction = LlmJob {
            want_prediction: false,
            ..job()
        };
        assert_eq!(
            result(None, Some("，適合出門")).ghost_for(&no_prediction),
            None
        );
    }
}
