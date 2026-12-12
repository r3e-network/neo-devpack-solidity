use super::*;

impl VMBridge {
    pub(crate) fn apply_storage_overlay(
        &self,
        context: &mut execution::ExecutionContext,
        storage: &mut storage::StorageManager,
    ) -> Result<Vec<String>, RuntimeError> {
        let mut accounts = Vec::new();
        for (account, entries) in context
            .drain_dirty_storage_overlay()
            .into_iter()
            .chain(context.take_child_storage())
        {
            for (key, value) in entries {
                match value {
                    Some(bytes) => storage.set(&account, &key, &bytes)?,
                    None => storage.delete(&account, &key)?,
                }
            }
            accounts.push(account);
        }
        Ok(accounts)
    }
}
