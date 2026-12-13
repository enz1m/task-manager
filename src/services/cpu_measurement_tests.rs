use super::*;

#[test]
fn reused_process_identity_never_inherits_a_previous_cpu_sample() {
    let target = ProcessTarget {
        pid: "4242".into(),
        start_time_ticks: 100,
        kernel_uid: Some(1000),
    };
    let now = Instant::now();
    let first = ProcessCpuSample {
        user_ticks: 100,
        system_ticks: 0,
        sampled_at: now,
    };
    let mut samples = ProcessCpuSamples::new();
    process_cpu_reading(
        &ProcessCpuSamples::new(),
        &mut samples,
        target.clone(),
        first,
        100.0,
        4,
    );
    let next = ProcessCpuSample {
        user_ticks: 120,
        sampled_at: now + Duration::from_secs(1),
        ..first
    };
    assert_eq!(
        process_cpu_reading(
            &samples,
            &mut ProcessCpuSamples::new(),
            target.clone(),
            next,
            100.0,
            4
        ),
        "5.0%"
    );
    assert_eq!(
        process_cpu_reading(
            &samples,
            &mut ProcessCpuSamples::new(),
            ProcessTarget {
                start_time_ticks: 200,
                ..target
            },
            next,
            100.0,
            4
        ),
        "—"
    );
}
