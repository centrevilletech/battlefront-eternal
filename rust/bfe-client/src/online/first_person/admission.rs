use super::Prepared;

impl Prepared {
    pub(crate) fn without_classic_rigs() -> Self {
        Self {
            resources: Vec::new(),
            nodes: 0,
            cockpits: Default::default(),
        }
    }
}
