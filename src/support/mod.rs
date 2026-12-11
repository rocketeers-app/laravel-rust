//! Pure helpers shared by the reporter, the recorder and the agent. Every one of them mirrors a PHP
//! class of `rocketeers-app/laravel` byte for byte, which the shared vectors in `tests/vectors` hold.

pub mod path_mask;
pub mod redactor;
pub mod signature;
pub mod time;
pub mod uuid;
