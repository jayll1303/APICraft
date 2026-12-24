//! The `.bru` collection model of APICraft: parsing, serializing, loading and interpolation.

pub mod bru;
pub mod collection;
pub mod interpolate;
pub mod model;
pub mod oauth2;
pub mod openapi;

pub use bru::{
    BruParseError, parse_bru_environment, parse_bru_folder, parse_bru_request,
    serialize_bru_environment, serialize_bru_folder, serialize_bru_request,
};
pub use collection::{CollectionError, is_ignored_dir, load_collection, parse_dotenv};
pub use interpolate::{interpolate, unresolved_variables};
pub use model::{
    AuthConfig, BruEnvironment, BruRequest, Collection, CollectionItem, FolderConfig, HttpMethod,
    KeyValue, RequestBody, RequestMeta,
};
pub use oauth2::{DEFAULT_CREDENTIALS_ID, OAuth2, OAuth2Params};
pub use openapi::{ImportedRequest, OpenApiImport, import_openapi};
