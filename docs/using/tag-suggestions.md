# Tag suggestions

Set up [FoidFinder](https://github.com/ZZU1U/nujijushi/blob/main/contrib/foidfinder/README.md) on the machine running `nujijushi`. Haruka can run on CPU through ONNX Runtime. Add this section to `config.toml` and restart `nujijushi`.

```toml
[tag_suggestions]
enabled = true
tagger_port = 8790
online_fallback = false
```

Open a post and choose **Suggest tags**. Review the character and franchise suggestions, then save or discard each one. FoidFinder runs locally and supplies both character and series tags. The review fills to three characters when enough eligible guesses are available and labels guesses below the model's threshold **Low confidence**.

The optional online fallback checks local mappings and the cache, then queries Danbooru using the names or known IDs of up to three unresolved strong character matches. It verifies a single franchise from the character wiki's introduction. Images stay on the machine. Successful matches can be reused offline, and definitive misses are cached for seven days.
