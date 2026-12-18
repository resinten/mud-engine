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
}
