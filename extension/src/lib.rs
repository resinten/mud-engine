use godot::prelude::*;

struct MudExtension;

#[gdextension]
unsafe impl ExtensionLibrary for MudExtension {}

#[derive(GodotClass)]
#[class(init, base=RefCounted)]
struct MudEngine {
    engine: mud::Engine,
}

#[godot_api]
impl MudEngine {
    #[func]
    fn execute(&mut self, command: GString) -> GString {
        GString::from(self.engine.respond(&command.to_string()).as_str())
    }
    #[cfg(feature = "debug-server")]
    #[func]
    fn start_debug(&mut self) -> GString {
        match self.engine.start_debug() {
            Ok(info) => GString::from(info.to_string().as_str()),
            Err(msg) => {
                godot_error!("{msg}");
                GString::new()
            }
        }
    }
    #[cfg(feature = "debug-server")]
    #[func]
    fn poll_debug(&mut self) -> GString {
        self.engine
            .poll_debug()
            .map(|d| GString::from(d.to_string().as_str()))
            .unwrap_or_default()
    }
    #[cfg(feature = "debug-server")]
    #[func]
    fn stop_debug(&mut self) {
        self.engine.stop_debug()
    }
}
