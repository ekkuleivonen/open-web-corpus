# Notices for the data-centre address table

The program contains `ipv4.bin` and `ipv6.bin`, a table of public address ranges known to belong to data centres. It is made from [OpenASN](https://github.com/openasn/openasn), which dedicates its data to the public domain ([CC0 1.0](https://creativecommons.org/publicdomain/zero/1.0/)). [release.json](https://github.com/ekkuleivonen/open-web-corpus/blob/main/crates/owc/data-centres/release.json) names the release and its hash. OpenASN builds on the sources below.

**What OWC changed.** The table keeps only the ranges OpenASN calls hosting that are also on a data-centre, hosting or content delivery network list. Ranges that touch are joined. Everything else, including network numbers and names, is left out. None of the sources below endorses OWC.

## RouteViews

[![RouteViews](https://assets.routeviews.org/logos/png/transparent-background/routeviews-powered-by-black_transparent_SMALL.png)](https://www.routeviews.org/)

This product utilizes data provided by RouteViews ([www.routeviews.org](https://www.routeviews.org/)). Use of this data is subject to the [CC BY 4.0 license](https://creativecommons.org/licenses/by/4.0/).

With contributions from network operators and volunteers all over the world, RouteViews collects BGP data by direct peering at Internet Exchange Points (IXPs) or multi-hop peering. Data are archived and made publicly available for download at archive.routeviews.org, lg.routeviews.org, and api.routeviews.org.

OpenASN works out which network announces each address range from RouteViews data.

## Public domain sources

With thanks to [ipverse](https://github.com/ipverse/as-metadata) for the kinds of network and [Wikidata](https://www.wikidata.org/wiki/Property:P3797), both CC0 1.0.

## X4BNet lists_vpn

https://github.com/X4BNet/lists_vpn

```
MIT License

Copyright (c) 2026 X4B (Mathew Heard)

Permission is hereby granted, free of charge, to any person obtaining a copy
of this software and associated documentation files (the "Software"), to deal
in the Software without restriction, including without limitation the rights
to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
copies of the Software, and to permit persons to whom the Software is
furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all
copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
SOFTWARE.
```

## bad-asn-list

https://github.com/brianhama/bad-asn-list

```
MIT License

Copyright (c) 2025 Brian Hamachek

Permission is hereby granted, free of charge, to any person obtaining a copy
of this software and associated documentation files (the "Software"), to deal
in the Software without restriction, including without limitation the rights
to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
copies of the Software, and to permit persons to whom the Software is
furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all
copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
SOFTWARE.
```
