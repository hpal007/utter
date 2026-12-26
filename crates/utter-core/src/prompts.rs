//! The model prompts, embedded byte for byte from `crates/utter-core/prompts/` by `build.rs`.

include!(concat!(env!("OUT_DIR"), "/prompts.rs"));

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_prompt_file_is_a_constant() {
        let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/prompts");
        let files = std::fs::read_dir(dir)
            .expect("the prompts folder")
            .filter(|e| {
                e.as_ref()
                    .is_ok_and(|e| e.path().extension().is_some_and(|x| x == "txt"))
            })
            .count();
        assert_eq!(ALL.len(), files);
    }

    #[test]
    fn constants_drop_only_the_final_newline() {
        let path = concat!(env!("CARGO_MANIFEST_DIR"), "/prompts/context.txt");
        let file = std::fs::read_to_string(path).expect("context.txt");
        assert_eq!(format!("{CONTEXT}\n"), file);
    }
}
