use super::{Bridge, MapCamera, Scene};
use crate::online::{
    first_person, first_person2,
    receiver::Receiver,
    replay::{History, Replay},
    replicas::Replicas,
};
use bfe_content_native::BattleContent;
use bfe_family::GameFamily;

mod second;
use second::Second;

pub(super) enum Prepared {
    Classic(Box<first_person::Prepared>),
    Second(Box<first_person2::Prepared>),
}

impl Prepared {
    pub(super) fn new(content: &mut BattleContent) -> Result<Self, String> {
        match content.content.battle.family {
            GameFamily::Swbf1 => Ok(Self::Classic(Box::new(first_person::Prepared::new(content)?))),
            GameFamily::Swbf2 => Ok(Self::Second(Box::new(first_person2::Prepared::new(content)?))),
        }
    }

    pub(super) async fn admit(
        self,
        content: &BattleContent,
        bridge: &mut Bridge,
        textures: &[u32],
    ) -> Result<(first_person::Prepared, Admission), String> {
        match self {
            Self::Classic(views) => Ok((*views, Admission::classic())),
            Self::Second(views) => {
                let second = Second::admit(*views, content, bridge, textures).await?;
                Ok((
                    first_person::Prepared::without_classic_rigs(),
                    Admission {
                        poll: Second::poll,
                        present: Scene::present_second,
                        append: |admission, online, bridge| {
                            admission
                                .second
                                .as_ref()
                                .map_or((0, 0), |v| v.arms.append(bridge, online.cameras.arms.sleeves))
                        },
                        second: Some(Box::new(second)),
                    },
                ))
            }
        }
    }
}

type Present = fn(&mut Scene, &Receiver, &Replay, &History, &mut MapCamera, f64, f64);
type Append = fn(&Admission, &Replicas, &mut Bridge) -> (usize, usize);

pub(crate) struct Admission {
    poll: fn(
        &mut Admission,
        &mut crate::local::thread::WorldThread,
        &mut Receiver,
        f64,
    ) -> Result<usize, String>,
    pub(super) present: Present,
    pub(super) append: Append,
    second: Option<Box<Second>>,
}

impl Admission {
    pub(super) fn cockpit_active(&self, online: &Replicas) -> bool {
        self.second.as_ref().map_or(online.first_person.cockpit_active(), |state| state.arms.cockpit_active())
    }

    /// This runs between the world and arms uploads. It can reuse record
    /// zero without consuming either pass's record or joint capacity.
    pub(super) fn append_avatar(
        &self,
        online: &mut Replicas,
        characters: Option<&mut crate::characters::Characters>,
        bridge: &mut Bridge,
    ) {
        match &self.second {
            Some(second) if second.arms.is_visible() => {
                if let Some(characters) = characters {
                    characters.append_avatar(bridge);
                }
            }
            None => online.append_avatar(bridge),
            _ => {}
        }
    }

    pub(super) fn classic() -> Self {
        Self {
            poll: |_, world, receiver, now| world.poll_publications(receiver, now),
            present: Scene::present_classic,
            append: |_, online, bridge| online.first_person.append(&online.units, bridge, online.cameras.arms.sleeves),
            second: None,
        }
    }

    pub(crate) fn poll(
        &mut self,
        world: &mut crate::local::thread::WorldThread,
        receiver: &mut Receiver,
        now: f64,
    ) -> Result<usize, String> {
        (self.poll)(self, world, receiver, now)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classic_admission_has_no_second_game_resources() {
        let admission = Admission::classic();
        assert!(admission.second.is_none());
        assert!(std::ptr::fn_addr_eq(
            admission.present,
            Scene::present_classic as Present
        ));
    }
}
