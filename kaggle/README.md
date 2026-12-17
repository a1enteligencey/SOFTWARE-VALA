# AYRA Kaggle GPU experiments

This notebook uses Kaggle's optional GPU for short, synthetic Hindi/Hinglish
quality and latency comparisons of Qwen2.5 3B/7B Instruct in 4-bit mode:

- [`ayra_gpu_benchmark.ipynb`](./ayra_gpu_benchmark.ipynb)

It does not send AYRA conversations, credentials, or live user data to Kaggle.
It writes only model, accelerator, timing, token-count, and peak-memory metrics
to `/kaggle/working/ayra_gpu_benchmark.json`; generated examples are printed for
manual quality review but are not stored in that report.

## Run on Kaggle

1. Import the notebook into the signed-in Kaggle account.
2. In notebook **Settings → Accelerator**, choose an available GPU. GPU access
   and weekly quotas are controlled by Kaggle and may not be available to every
   account.
   Kaggle may require phone verification before enabling accelerators; complete
   that only through Kaggle's own account UI with the account owner's number.
3. Enable notebook Internet only if the model weights or Python packages need
   to be downloaded.
4. Run all cells and download `ayra_gpu_benchmark.json` from the notebook
   output.

The notebook deliberately checks for a CUDA GPU and stops with an explicit
message if none is assigned. Do not add Kaggle API keys, Hugging Face tokens,
AYRA credentials, or conversation exports to the notebook.
Do not use a shared phone number or share an SMS verification code.

Kaggle notebooks are temporary, quota-limited compute sessions, not an
always-on inference endpoint. This workflow is for evaluating a smaller model
before an operator deliberately changes the production Ollama configuration.
It does not route production requests to Kaggle or deploy a model automatically.
