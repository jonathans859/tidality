use crate::{
    client::{TidalClient, models::page::PageResponse},
    error::TidalError,
};

impl TidalClient {
    /// A GET of any v1 (or, with `v2`, v2) endpoint as JSON, with the country code and
    /// `params`: for endpoints this crate has no call or model for. (Tidality's addition.)
    /// A v2 PUT with query parameters, for collection writes this crate has no call for
    /// (moving playlists between folders, renaming a folder). Returns the body as text.
    pub async fn put_any_v2(&self, path: impl Into<String>, params: &[(&str, String)]) -> Result<String, TidalError> {
        let mut request = self.request(reqwest::Method::PUT, path).with_country_code();
        for (key, value) in params {
            request = request.with_param(*key, value.clone());
        }
        request.with_base_url(crate::urls::API_V2_LOCATION).send_raw().await
    }

    pub async fn get_any_json(
        &self,
        path: impl Into<String>,
        v2: bool,
        params: &[(&str, String)],
    ) -> Result<serde_json::Value, TidalError> {
        let mut request = self.request(reqwest::Method::GET, path).with_country_code();
        for (key, value) in params {
            request = request.with_param(*key, value.clone());
        }
        if v2 {
            request = request.with_base_url(crate::urls::API_V2_LOCATION);
        }
        request.send().await
    }

    /// Retrieves a page by its slug
    pub async fn get_page(&self, slug: impl Into<String>) -> Result<PageResponse, TidalError> {
        self.request(reqwest::Method::GET, format!("/pages/{}", slug.into()))
            .with_country_code()
            .with_locale()
            .with_web_stuff()
            .send()
            .await
    }

    /// Retrieves the explore page
    pub async fn get_explore_page(&self) -> Result<PageResponse, TidalError> {
        self.get_page("explore").await
    }

    /// Removes the leading `/`, `v1/`, and `pages/` from a page slug, if present
    pub fn normalize_page_slug(&self, slug: impl Into<String>) -> String {
        slug.into()
            .trim_start_matches('/')
            .trim_start_matches("v1/")
            .trim_start_matches("pages/")
            .to_string()
    }
}
