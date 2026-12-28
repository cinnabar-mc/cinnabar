//! Microsoft's sign-in page in a window of the client, for the core's `-web-sign-in` mode.
//!
//! The core owns the sign-in; the window only shows its page and writes one answer line to its
//! stdin. Closing the window closes stdin, which ends the attempt. Platforms without a window
//! keep the device code.

use std::io::Write;

use serde_json::json;
use url::Url;

#[cfg(windows)]
mod windows;

/// A sign-in page the core offered and the address its redirect starts with.
#[derive(Debug, Eq, PartialEq)]
pub(crate) struct Page {
    authorize_url: String,
    redirect_uri: String,
}

impl Page {
    /// Admits only Microsoft's own page and the app redirect, which no website can serve.
    pub(crate) fn new(authorize_url: String, redirect_uri: String) -> Option<Self> {
        let page = Url::parse(&authorize_url).ok()?;
        let redirect = Url::parse(&redirect_uri).ok()?;
        (page.scheme() == "https"
            && page.host_str() == Some("login.live.com")
            && page.port().is_none()
            && page.username().is_empty()
            && page.password().is_none()
            && redirect.scheme().starts_with("ms-xal-"))
        .then_some(Self {
            authorize_url,
            redirect_uri,
        })
    }
}

/// How a window ended, other than being closed.
#[cfg_attr(not(windows), expect(dead_code, reason = "no window on this platform"))]
enum Answer {
    Redirect(String),
    /// The player chose the code, or the window could not show the page.
    UseCode,
}

impl Answer {
    fn write(self, mut stdin: impl Write) -> std::io::Result<()> {
        let line = match self {
            Self::Redirect(url) => json!({"v": 1, "redirect_url": url}),
            Self::UseCode => json!({"v": 1, "use_code": true}),
        };
        writeln!(stdin, "{line}")?;
        stdin.flush()
    }
}

/// An open sign-in window; dropping it closes the window.
#[derive(Debug)]
pub(crate) struct SignInWindow {
    #[cfg(windows)]
    _handle: windows::Handle,
}

/// Whether this device can show the sign-in window.
pub(crate) fn available() -> bool {
    #[cfg(windows)]
    {
        windows::available()
    }
    #[cfg(not(windows))]
    {
        false
    }
}

/// Shows `page` and answers the core on `stdin` once the player is done.
pub(crate) fn open(page: Page, stdin: impl Write + Send + 'static) -> SignInWindow {
    #[cfg(windows)]
    {
        SignInWindow {
            _handle: windows::open(page, move |answer| {
                // The redirect holds a credential, so only the failure's kind is logged.
                if let Some(answer) = answer
                    && let Err(error) = answer.write(stdin)
                {
                    tracing::warn!(kind = ?error.kind(), "sign-in answer not delivered");
                }
            }),
        }
    }
    #[cfg(not(windows))]
    {
        let _ = page;
        if let Err(error) = Answer::UseCode.write(stdin) {
            tracing::warn!(kind = ?error.kind(), "sign-in answer not delivered");
        }
        SignInWindow {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PAGE: &str = "https://login.live.com/oauth20_authorize.srf?state=a";
    const REDIRECT: &str = "ms-xal-0000000048183522://auth";

    #[test]
    fn only_microsofts_page_and_an_app_redirect_are_shown() {
        assert!(Page::new(PAGE.into(), REDIRECT.into()).is_some());
        for (page, redirect) in [
            ("http://login.live.com/", REDIRECT),
            ("https://login.live.com.example.test/", REDIRECT),
            ("https://login.live.com@example.test/", REDIRECT),
            ("https://user@login.live.com/", REDIRECT),
            ("https://login.live.com:8443/", REDIRECT),
            (PAGE, "https://example.test/"),
            (PAGE, ""),
        ] {
            assert_eq!(
                Page::new(page.into(), redirect.into()),
                None,
                "{page} {redirect}"
            );
        }
    }

    #[test]
    fn answers_are_one_json_line() {
        let mut line = Vec::new();
        Answer::Redirect(format!("{REDIRECT}?code=\"\n"))
            .write(&mut line)
            .unwrap();
        assert_eq!(line.iter().filter(|&&byte| byte == b'\n').count(), 1);
        let answer: serde_json::Value = serde_json::from_slice(&line).unwrap();
        assert_eq!(
            answer,
            json!({"v": 1, "redirect_url": format!("{REDIRECT}?code=\"\n")})
        );

        line.clear();
        Answer::UseCode.write(&mut line).unwrap();
        assert_eq!(line, b"{\"use_code\":true,\"v\":1}\n");
    }
}
