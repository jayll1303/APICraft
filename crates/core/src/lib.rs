//! The `.bru` collection model of APICraft: parsing, serializing, loading and interpolation.

pub mod bru;
pub mod collection;
pub mod import;
pub mod insomnia;
pub mod interpolate;
pub mod model;
pub mod oauth2;
pub mod openapi;
pub mod postman;
mod secret_text;

pub use bru::{
    BruParseError, parse_bru_environment, parse_bru_folder, parse_bru_request,
    serialize_bru_environment, serialize_bru_folder, serialize_bru_request,
};
pub use collection::{
    CollectionError, is_ignored_dir, load_collection, load_environments, parse_dotenv,
};
pub use import::{
    CollectionImport, ImportedEnvironment, ImportedRequest, MAX_NAME_BYTES, Unsupported, cut_name,
};
pub use insomnia::{import_insomnia, insomnia_environment_names, insomnia_file};
pub use interpolate::{interpolate, unresolved_variables};
pub use model::{
    AuthConfig, BruEnvironment, BruRequest, Collection, CollectionItem, FolderConfig, HttpMethod,
    KeyValue, RequestBody, RequestMeta, WsMessage,
};
pub use oauth2::{DEFAULT_CREDENTIALS_ID, OAuth2, OAuth2Params};
pub use openapi::{OpenApiImport, import_openapi};
pub use postman::{PostmanFile, import_postman, postman_environment_name, postman_file};
pub use secret_text::{is_secret_name, remove_secrets};
