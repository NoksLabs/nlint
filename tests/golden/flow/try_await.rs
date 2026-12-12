async fn operators(path: &str) -> Result<String, Error> {
    let body = fetch(path).await?.text().await?;
    let n = body.trim().parse::<u32>()?;
    let wrapped = (load(path)?).value;
    Ok(format!("{n}{wrapped}"))
}

fn try_on_subject(r: Result<u8, E>) -> Result<u8, E> {
    let v = r?;
    Ok(v)
}
