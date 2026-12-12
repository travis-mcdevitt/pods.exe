// Gives pods.exe its icon.
fn main() {
    embed_resource::compile("assets/pods.rc", embed_resource::NONE)
        .manifest_required()
        .unwrap();
}
