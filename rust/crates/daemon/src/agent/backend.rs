use crate::error::ToolError;
use crate::tools::{error::PublicError, screen::ScreenPermit};
use serde_json::Value;
use std::sync::Arc;

use super::tool_inputs::{WebSearchInput, WebSearchResult};

#[derive(Debug)]
pub(crate) enum ToolCallError {
    Tool(PublicError),
    #[cfg(unix)]
    Host(ToolError),
}

#[cfg(all(unix, not(test)))]
pub(crate) use live::Backend;

#[cfg(unix)]
mod live {
    use super::*;
    use crate::tools::Tools;

    type CurrentTools = dyn Fn() -> Result<Arc<Tools>, ToolError> + Send + Sync;
    type BrowserSearch =
        dyn Fn(WebSearchInput) -> Result<Vec<WebSearchResult>, ToolError> + Send + Sync;

    #[derive(Clone)]
    pub(crate) struct Backend {
        current: Arc<CurrentTools>,
        search: Arc<BrowserSearch>,
    }

    impl Backend {
        pub(crate) fn new(
            current: impl Fn() -> Result<Arc<Tools>, ToolError> + Send + Sync + 'static,
            search: impl Fn(WebSearchInput) -> Result<Vec<WebSearchResult>, ToolError>
            + Send
            + Sync
            + 'static,
        ) -> Self {
            Self {
                current: Arc::new(current),
                search: Arc::new(search),
            }
        }

        pub(crate) fn call(
            &self,
            tool: &str,
            action: &str,
            input: Value,
        ) -> Result<Value, ToolCallError> {
            (self.current)()
                .map_err(ToolCallError::Host)?
                .call(tool, action, input)
                .map_err(ToolCallError::Tool)
        }

        pub(crate) async fn acquire_screen(&self) -> Result<Option<Arc<ScreenPermit>>, ToolError> {
            (self.current)()?.screen.input.hold().await.map(Some)
        }

        pub(crate) fn read_image(&self, image: &str) -> Result<(Vec<u8>, String), ToolError> {
            (self.current)()?.read_image(image)
        }

        pub(crate) fn web_search(
            &self,
            input: WebSearchInput,
        ) -> Result<Vec<WebSearchResult>, ToolError> {
            (self.search)(input)
        }
    }
}

#[cfg(test)]
pub(crate) use fake::{Backend, TestBackend};

#[cfg(test)]
mod fake {
    use super::*;
    use crate::error::ErrorCode;

    pub(crate) trait TestBackend: Send + Sync {
        fn call(&self, tool: &str, action: &str, input: Value) -> Result<Value, ToolCallError>;
        fn read_image(&self, image: &str) -> Result<(Vec<u8>, String), ToolError>;

        fn web_search(&self, _input: WebSearchInput) -> Result<Vec<WebSearchResult>, ToolError> {
            Err(ToolError::new(
                ErrorCode::CapabilityUnavailable,
                "frontend web search is unavailable",
            ))
        }
    }

    #[derive(Clone)]
    pub(crate) enum Backend {
        #[cfg(unix)]
        Live(live::Backend),
        Fake(Arc<dyn TestBackend>),
    }

    impl Backend {
        #[cfg(unix)]
        pub(crate) fn new(
            current: impl Fn() -> Result<Arc<crate::tools::Tools>, ToolError> + Send + Sync + 'static,
            search: impl Fn(WebSearchInput) -> Result<Vec<WebSearchResult>, ToolError>
            + Send
            + Sync
            + 'static,
        ) -> Self {
            Self::Live(live::Backend::new(current, search))
        }

        pub(crate) fn call(
            &self,
            tool: &str,
            action: &str,
            input: Value,
        ) -> Result<Value, ToolCallError> {
            match self {
                #[cfg(unix)]
                Self::Live(backend) => backend.call(tool, action, input),
                Self::Fake(backend) => backend.call(tool, action, input),
            }
        }

        pub(crate) async fn acquire_screen(&self) -> Result<Option<Arc<ScreenPermit>>, ToolError> {
            match self {
                #[cfg(unix)]
                Self::Live(backend) => backend.acquire_screen().await,
                Self::Fake(_) => Ok(None),
            }
        }

        pub(crate) fn read_image(&self, image: &str) -> Result<(Vec<u8>, String), ToolError> {
            match self {
                #[cfg(unix)]
                Self::Live(backend) => backend.read_image(image),
                Self::Fake(backend) => backend.read_image(image),
            }
        }

        pub(crate) fn web_search(
            &self,
            input: WebSearchInput,
        ) -> Result<Vec<WebSearchResult>, ToolError> {
            match self {
                #[cfg(unix)]
                Self::Live(backend) => backend.web_search(input),
                Self::Fake(backend) => backend.web_search(input),
            }
        }
    }
}
