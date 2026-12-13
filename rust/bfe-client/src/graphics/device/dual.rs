//! Keep the original NGX device until both providers accept the same device.
pub(crate) fn open<G, X, D>(
    graphics: &mut G,
    with_xess: impl FnOnce(&G) -> Result<(G, X), String>,
    mut open_dlss: impl FnMut(&G) -> Result<D, String>,
) -> Result<(D, Option<X>), String> {
    let combined = with_xess(graphics).and_then(|(candidate, xess)| {
        let dlss = open_dlss(&candidate)?;
        *graphics = candidate;
        Ok((dlss, Some(xess)))
    });
    combined.or_else(|error| {
        eprintln!("graphics: cannot share a DLSS and XeSS device ({error}), trying DLSS alone");
        Ok((open_dlss(graphics)?, None))
    })
}

#[cfg(test)]
mod tests {
    use super::open;
    use std::rc::Rc;

    #[test]
    fn both_providers_use_the_same_device_and_open_ngx_once() {
        let mut graphics = "ngx";
        let mut attempts = Vec::new();
        let (dlss, xess) = open(
            &mut graphics,
            |source| {
                assert_eq!(*source, "ngx");
                Ok(("shared", "shared"))
            },
            |device| {
                attempts.push(*device);
                Ok(*device)
            },
        )
        .unwrap();
        assert_eq!(attempts, ["shared"]);
        assert_eq!((graphics, dlss, xess), ("shared", "shared", Some("shared")));
    }

    #[test]
    fn missing_intel_requirements_leave_the_original_device_intact() {
        let mut graphics = "ngx";
        let result = open(
            &mut graphics,
            |_| Err::<(_, ()), _>("missing XeSS extension".into()),
            |device| Ok(*device),
        );
        assert_eq!(result, Ok(("ngx", None)));
        assert_eq!(graphics, "ngx");
    }

    #[test]
    fn failed_shared_ngx_releases_xess_before_retrying_the_original() {
        let mut graphics = "ngx";
        let context = Rc::new(());
        let mut attempts = Vec::new();
        let (dlss, xess) = open(
            &mut graphics,
            |_| Ok(("shared", context.clone())),
            |device| {
                attempts.push(*device);
                if *device == "shared" {
                    return Err("NGX rejected the shared device".into());
                }
                assert_eq!(Rc::strong_count(&context), 1);
                Ok(*device)
            },
        )
        .unwrap();
        assert_eq!(attempts, ["shared", "ngx"]);
        assert_eq!((graphics, dlss, xess), ("ngx", "ngx", None));
    }

    #[test]
    fn two_ngx_failures_propagate_the_standalone_error() {
        let mut graphics = "ngx";
        let result = open(
            &mut graphics,
            |_| Ok(("shared", ())),
            |device| Err::<(), _>(format!("failed on {device}")),
        );
        assert_eq!(result, Err("failed on ngx".into()));
        assert_eq!(graphics, "ngx");
    }
}
