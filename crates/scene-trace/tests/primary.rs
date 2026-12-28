//! GPU: images of the first surface each ray meets.

#[test]
#[ignore = "requires a Vulkan adapter with ray query"]
fn a_supported_adapter_opens_a_device() {
    scene_trace::TraceRenderer::support().unwrap();
    scene_trace::TraceRenderer::new().unwrap();
}
