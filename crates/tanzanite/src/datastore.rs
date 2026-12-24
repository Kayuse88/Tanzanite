//! Typed container extensions shared by data service integrations.
use crate::{
    Container, ContainerMount, MountSource, Parameter, Resource, ResourceKindSpec, ResourceRef,
    ServiceReference,
};

/// An integration whose data directory can be backed by a volume.
pub trait DataStore {
    const DATA_DIRECTORY: &'static str;
}

/// A server image that initializes an empty data directory on first use.
/// Its base connection URI must end in a slash.
pub trait DatabaseServer: DataStore {
    const DATABASE_ENV: &'static str;
    /// Quote an identifier for a secondary database. Names are restricted to
    /// letters, digits, hyphens and underscores before any script is written.
    fn create_database(name: &str) -> String;
}

impl<T: DataStore> Resource<'_, Container<T>> {
    /// Keep data in a named volume scoped to the Host directory and resource.
    pub fn data_volume(self) -> Self {
        let name = format!("{}-data", self.resource_ref().name);
        self.configure(|options| {
            options.mounts.push(ContainerMount {
                source: MountSource::ProjectVolume(name),
                target: T::DATA_DIRECTORY.to_owned(),
                read_only: false,
            })
        })
    }

    /// Use an existing volume or create it under the specified engine name.
    pub fn data_volume_named(self, name: impl Into<String>) -> Self {
        self.volume(name, T::DATA_DIRECTORY)
    }

    /// Tell the Host which generated secret must remain stable with this store's data.
    pub fn data_password(self, password: Parameter<'_>) -> Self {
        let name = password.name();
        self.configure(|options| options.data_password = Some(name))
    }
}

/// A logical database shares its server's lifetime, readiness and endpoint.
/// Referencing it exports a database-specific URI under the database name.
pub struct Database<'a, T> {
    server: Resource<'a, Container<T>>,
    index: usize,
}

impl<T> Copy for Database<'_, T> {}
impl<T> Clone for Database<'_, T> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<'a, T: DatabaseServer> Resource<'a, Container<T>> {
    /// Initialize a database when the image creates its data directory.
    /// Existing volumes are never migrated or modified by a Host preparation.
    pub fn add_database(self, name: impl Into<String>) -> Database<'a, T> {
        let name = name.into();
        let sql = T::create_database(&name);
        let mut index = 0;
        self.update(|spec| {
            let ResourceKindSpec::Container { options, .. } = &mut spec.kind else {
                unreachable!()
            };
            index = options.databases.len();
            if index == 0 {
                spec.env
                    .insert(T::DATABASE_ENV.to_owned(), name.clone().into());
            } else {
                options.init_sql.push_str(&sql);
                options.init_sql.push('\n');
            }
            options.databases.push(name);
        });
        Database {
            server: self,
            index,
        }
    }
}

impl<T> From<Database<'_, T>> for ResourceRef {
    fn from(db: Database<'_, T>) -> Self {
        db.server.into()
    }
}

impl<T> From<Database<'_, T>> for ServiceReference {
    fn from(db: Database<'_, T>) -> Self {
        db.server.inspect(|spec| {
            let ResourceKindSpec::Container { options, .. } = &spec.kind else {
                unreachable!()
            };
            Self {
                database: Some(options.databases[db.index].clone()),
                ..Self::from(spec.name.clone())
            }
        })
    }
}
impl<T> From<&Database<'_, T>> for ResourceRef {
    fn from(db: &Database<'_, T>) -> Self {
        (*db).into()
    }
}
impl<T> From<&Database<'_, T>> for ServiceReference {
    fn from(db: &Database<'_, T>) -> Self {
        (*db).into()
    }
}
