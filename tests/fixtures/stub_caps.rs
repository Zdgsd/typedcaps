use typedcaps::{needs, Fs, Net};

needs! {
    fn stub_fetch(url: &str) needs Net -> String {
        format!("<fetched {url}>")
    }
}

needs! {
    fn real_read(path: &str) needs Fs -> String {
        std::fs::read_to_string(path).unwrap_or_default()
    }
}

needs! {
    fn forwarding_read(path: &str) needs fs: Fs -> String {
        real_read(path, fs)
    }
}
